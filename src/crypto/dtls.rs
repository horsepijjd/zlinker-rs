use super::{Settings, CIPHERS, GROUPS};
use std::ffi::{c_char, c_int, c_long, c_void, CStr, CString};
use std::io::{self, ErrorKind};
use std::net::{SocketAddr, UdpSocket};
use std::ptr::{self, NonNull};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SUCCESS: c_int = 1;
const WANT_READ: c_int = 2;
const WANT_WRITE: c_int = 3;
const CBIO_WANT_IO: c_int = -2;
const PEM: c_int = 1;
const VERIFY_NONE: c_int = 0;
const MAX_DATAGRAM: usize = 2080;
pub const DATA_REQUEST: &[u8] = b"\x7eZNDATA1";

#[repr(C)]
struct ContextPtr {
    _private: [u8; 0],
}
#[repr(C)]
struct SessionPtr {
    _private: [u8; 0],
}
type Callback = unsafe extern "C" fn(*mut SessionPtr, *mut c_char, c_int, *mut c_void) -> c_int;

unsafe extern "C" {
    fn wolfSSL_Init() -> c_int;
    fn wolfDTLSv1_3_server_method() -> *mut c_void;
    fn wolfSSL_CTX_new(method: *mut c_void) -> *mut ContextPtr;
    fn wolfSSL_CTX_free(context: *mut ContextPtr);
    fn wolfSSL_CTX_set_cipher_list(context: *mut ContextPtr, list: *const c_char) -> c_int;
    fn wolfSSL_CTX_set_groups(context: *mut ContextPtr, groups: *mut c_int, len: c_int) -> c_int;
    fn wolfSSL_CTX_set_verify(context: *mut ContextPtr, mode: c_int, callback: *const c_void);
    fn wolfSSL_CTX_no_ticket_TLSv13(context: *mut ContextPtr) -> c_int;
    fn wolfSSL_CTX_use_certificate_chain_buffer_format(
        context: *mut ContextPtr,
        data: *const u8,
        len: c_long,
        format: c_int,
    ) -> c_int;
    fn wolfSSL_CTX_use_PrivateKey_buffer(
        context: *mut ContextPtr,
        data: *const u8,
        len: c_long,
        format: c_int,
    ) -> c_int;
    fn wolfSSL_CTX_check_private_key(context: *mut ContextPtr) -> c_int;
    fn wolfSSL_CTX_SetIORecv(context: *mut ContextPtr, recv: Callback);
    fn wolfSSL_CTX_SetIOSend(context: *mut ContextPtr, send: Callback);
    fn wolfSSL_new(context: *mut ContextPtr) -> *mut SessionPtr;
    fn wolfSSL_free(session: *mut SessionPtr);
    fn wolfSSL_SetIOReadCtx(session: *mut SessionPtr, io: *mut c_void);
    fn wolfSSL_SetIOWriteCtx(session: *mut SessionPtr, io: *mut c_void);
    fn wolfSSL_dtls_set_mtu(session: *mut SessionPtr, mtu: u16) -> c_int;
    fn wolfSSL_dtls_set_peer(session: *mut SessionPtr, peer: *mut c_void, len: u32) -> c_int;
    fn wolfSSL_dtls_set_using_nonblock(session: *mut SessionPtr, value: c_int);
    fn wolfSSL_dtls13_set_send_more_acks(session: *mut SessionPtr, value: c_int);
    fn wolfSSL_dtls_get_current_timeout(session: *mut SessionPtr) -> c_int;
    fn wolfSSL_dtls_got_timeout(session: *mut SessionPtr) -> c_int;
    fn wolfSSL_accept(session: *mut SessionPtr) -> c_int;
    fn wolfSSL_get_error(session: *mut SessionPtr, result: c_int) -> c_int;
    fn wolfSSL_read(session: *mut SessionPtr, data: *mut u8, len: c_int) -> c_int;
    fn wolfSSL_write(session: *mut SessionPtr, data: *const u8, len: c_int) -> c_int;
    fn wolfSSL_get_cipher_name(session: *mut SessionPtr) -> *const c_char;
    fn wolfSSL_get_negotiated_group(session: *mut SessionPtr) -> c_int;
    fn wolfSSL_group_to_name(session: *mut SessionPtr, group: c_int) -> *const c_char;
}

pub struct Context(NonNull<ContextPtr>);

impl Context {
    pub fn new(settings: &Settings, certificate: &[u8], key: &[u8]) -> io::Result<Rc<Self>> {
        const CIPHER_NAMES: [&str; 3] = [
            "TLS13-AES128-GCM-SHA256",
            "TLS13-AES256-GCM-SHA384",
            "TLS13-CHACHA20-POLY1305-SHA256",
        ];
        const GROUP_IDS: [c_int; 6] = [4588, 4587, 4589, 29, 23, 24];
        let mut ciphers: Vec<_> = (0..CIPHERS.len()).collect();
        let mut groups: Vec<_> = (0..GROUPS.len()).collect();
        super::restrict(
            &mut ciphers,
            &settings.preferred_ciphers,
            &settings.disallowed_ciphers,
            |i| CIPHERS[*i].into(),
        );
        super::restrict(
            &mut groups,
            &settings.preferred_groups,
            &settings.disallowed_groups,
            |i| GROUPS[*i].into(),
        );
        let mut groups: Vec<_> = groups.into_iter().map(|i| GROUP_IDS[i]).collect();
        let ciphers = CString::new(
            ciphers
                .into_iter()
                .map(|i| CIPHER_NAMES[i])
                .collect::<Vec<_>>()
                .join(":"),
        )
        .unwrap();
        let cert_len = c_long::try_from(certificate.len()).map_err(io::Error::other)?;
        let key_len = c_long::try_from(key.len()).map_err(io::Error::other)?;
        // wolfSSL owns the method after CTX_new. The context copies PEM and
        // algorithm lists, and the callback state is attached per session.
        unsafe {
            check(wolfSSL_Init(), "initialize")?;
            let context = Self(
                NonNull::new(wolfSSL_CTX_new(wolfDTLSv1_3_server_method()))
                    .ok_or_else(|| io::Error::other("could not allocate DTLS context"))?,
            );
            let ctx = context.0.as_ptr();
            check(
                wolfSSL_CTX_use_certificate_chain_buffer_format(
                    ctx,
                    certificate.as_ptr(),
                    cert_len,
                    PEM,
                ),
                "load certificate",
            )?;
            check(
                wolfSSL_CTX_use_PrivateKey_buffer(ctx, key.as_ptr(), key_len, PEM),
                "load private key",
            )?;
            check(
                wolfSSL_CTX_check_private_key(ctx),
                "match certificate with private key",
            )?;
            check(
                wolfSSL_CTX_set_cipher_list(ctx, ciphers.as_ptr()),
                "set DTLS ciphers",
            )?;
            check(
                wolfSSL_CTX_set_groups(ctx, groups.as_mut_ptr(), groups.len() as c_int),
                "set DTLS groups",
            )?;
            if wolfSSL_CTX_no_ticket_TLSv13(ctx) != 0 {
                return Err(io::Error::other("could not disable DTLS session tickets"));
            }
            wolfSSL_CTX_set_verify(ctx, VERIFY_NONE, ptr::null());
            wolfSSL_CTX_SetIORecv(ctx, receive);
            wolfSSL_CTX_SetIOSend(ctx, send);
            Ok(Rc::new(context))
        }
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        unsafe { wolfSSL_CTX_free(self.0.as_ptr()) }
    }
}

fn check(result: c_int, operation: &str) -> io::Result<()> {
    if result == SUCCESS {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "wolfSSL could not {operation} ({result})"
        )))
    }
}

struct Io {
    socket: UdpSocket,
    address: SocketAddr,
    input: Vec<u8>,
}

unsafe extern "C" fn receive(
    _: *mut SessionPtr,
    buf: *mut c_char,
    len: c_int,
    context: *mut c_void,
) -> c_int {
    // Both callbacks are synchronous and context is the Box owned by Session.
    let io = unsafe { &mut *context.cast::<Io>() };
    if io.input.is_empty() {
        return CBIO_WANT_IO;
    }
    let count = io.input.len();
    if len <= 0 || count > len as usize {
        io.input.clear();
        return -1;
    }
    unsafe { ptr::copy_nonoverlapping(io.input.as_ptr(), buf.cast::<u8>(), count) };
    io.input.clear();
    count as c_int
}

unsafe extern "C" fn send(
    _: *mut SessionPtr,
    buf: *mut c_char,
    len: c_int,
    context: *mut c_void,
) -> c_int {
    if len <= 0 {
        return -1;
    }
    let io = unsafe { &*context.cast::<Io>() };
    let data = unsafe { std::slice::from_raw_parts(buf.cast::<u8>(), len as usize) };
    match io.socket.send_to(data, io.address) {
        Ok(count) => count as c_int,
        Err(error) if error.kind() == ErrorKind::WouldBlock => CBIO_WANT_IO,
        Err(_) => -1,
    }
}

pub struct Session {
    session: NonNull<SessionPtr>,
    _context: Rc<Context>,
    io: Box<Io>,
    pub ready: bool,
    pub gameplay_plain: bool,
    opened: Instant,
    retry: Instant,
}

impl Session {
    pub fn pending(&mut self) -> bool {
        self.opened.elapsed() < Duration::from_secs(10) && self.handshake().is_ok()
    }
    pub fn new(context: &Rc<Context>, socket: &UdpSocket, address: SocketAddr) -> io::Result<Self> {
        let io = Box::new(Io {
            socket: socket.try_clone()?,
            address,
            input: Vec::new(),
        });
        let session = NonNull::new(unsafe { wolfSSL_new(context.0.as_ptr()) })
            .ok_or_else(|| io::Error::other("could not allocate DTLS peer"))?;
        let opened = Instant::now();
        let mut result = Self {
            session,
            _context: Rc::clone(context),
            io,
            ready: false,
            gameplay_plain: false,
            opened,
            retry: opened,
        };
        let state = (&mut *result.io as *mut Io).cast();
        let (mut route, length) = sockaddr(address);
        unsafe {
            wolfSSL_SetIOReadCtx(session.as_ptr(), state);
            wolfSSL_SetIOWriteCtx(session.as_ptr(), state);
            wolfSSL_dtls_set_using_nonblock(session.as_ptr(), 1);
            wolfSSL_dtls13_set_send_more_acks(session.as_ptr(), 1);
            check(
                wolfSSL_dtls_set_peer(session.as_ptr(), route.as_mut_ptr().cast(), length),
                "set DTLS peer address",
            )?;
            check(wolfSSL_dtls_set_mtu(session.as_ptr(), 1150), "set DTLS MTU")?;
        }
        Ok(result)
    }

    pub fn initial(packet: &[u8]) -> bool {
        packet.len() >= 25 && packet[..3] == [22, 254, 253] && packet[13] == 1
    }

    fn result(&self, result: c_int) -> io::Result<usize> {
        if result > 0 {
            return Ok(result as usize);
        }
        let error = unsafe { wolfSSL_get_error(self.session.as_ptr(), result) };
        match error {
            WANT_READ | WANT_WRITE => Err(ErrorKind::WouldBlock.into()),
            _ => Err(io::Error::other(format!("DTLS session error {error}"))),
        }
    }

    pub fn read(&mut self, packet: Option<&[u8]>) -> io::Result<Option<Vec<u8>>> {
        if let Some(packet) = packet {
            self.io.input.clear();
            self.io.input.extend_from_slice(packet);
        }
        if !self.ready {
            self.handshake()?;
            if !self.ready {
                return Ok(None);
            }
        }
        let mut plaintext = vec![0; MAX_DATAGRAM];
        let result = unsafe {
            wolfSSL_read(
                self.session.as_ptr(),
                plaintext.as_mut_ptr(),
                MAX_DATAGRAM as c_int,
            )
        };
        match self.result(result) {
            Ok(len) => {
                plaintext.truncate(len);
                Ok(Some(plaintext))
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub fn handshake(&mut self) -> io::Result<()> {
        if self.ready {
            return Ok(());
        }
        if self.opened.elapsed() >= Duration::from_secs(10) {
            return Err(ErrorKind::TimedOut.into());
        }
        let session = self.session.as_ptr();
        let result = unsafe { wolfSSL_accept(session) };
        match self.result(result) {
            Ok(_) => {
                check(
                    unsafe { wolfSSL_dtls_set_mtu(session, MAX_DATAGRAM as u16) },
                    "set DTLS application MTU",
                )?;
                self.ready = true;
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                let timeout = unsafe { wolfSSL_dtls_get_current_timeout(session) }.max(1) as u64;
                if self.retry.elapsed() >= Duration::from_secs(timeout) {
                    check(
                        unsafe { wolfSSL_dtls_got_timeout(session) },
                        "retry DTLS handshake",
                    )?;
                    self.retry = Instant::now();
                }
            }
            Err(error) => return Err(error),
        }
        Ok(())
    }

    pub fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.gameplay_plain && crate::udp::is_gameplay_datagram(data) {
            return self.io.socket.send_to(data, self.io.address);
        }
        self.result(unsafe {
            wolfSSL_write(self.session.as_ptr(), data.as_ptr(), data.len() as c_int)
        })
    }

    pub fn description(&self) -> String {
        let session = self.session.as_ptr();
        let (cipher, group) = unsafe {
            let cipher = wolfSSL_get_cipher_name(session);
            let id = wolfSSL_get_negotiated_group(session);
            (cipher, wolfSSL_group_to_name(session, id))
        };
        let name = |value: *const c_char| {
            if value.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(value) }
                    .to_string_lossy()
                    .into_owned()
            }
        };
        let mode = if self.gameplay_plain { "DATA" } else { "ALL" };
        format!("{mode} DTLS 1.3 {} {}", name(cipher), name(group))
    }
}

fn sockaddr(address: SocketAddr) -> ([u8; 28], u32) {
    // Windows and Linux both put the family and network-order port first.
    const AF_INET: u16 = 2;
    #[cfg(windows)]
    const AF_INET6: u16 = 23;
    #[cfg(not(windows))]
    const AF_INET6: u16 = 10;
    let mut bytes = [0; 28];
    bytes[2..4].copy_from_slice(&address.port().to_be_bytes());
    let length = match address {
        SocketAddr::V4(address) => {
            bytes[..2].copy_from_slice(&AF_INET.to_ne_bytes());
            bytes[4..8].copy_from_slice(&address.ip().octets());
            16
        }
        SocketAddr::V6(address) => {
            bytes[..2].copy_from_slice(&AF_INET6.to_ne_bytes());
            bytes[4..8].copy_from_slice(&address.flowinfo().to_be_bytes());
            bytes[8..24].copy_from_slice(&address.ip().octets());
            bytes[24..28].copy_from_slice(&address.scope_id().to_ne_bytes());
            28
        }
    };
    (bytes, length)
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe { wolfSSL_free(self.session.as_ptr()) }
    }
}
