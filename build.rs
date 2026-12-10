use std::path::Path;

fn main() {
    println!("cargo:rerun-if-env-changed=ZLINKER_WOLFSSL_LIB_DIR");
    println!("cargo:rerun-if-changed=third_party/wolfssl/CMakeLists.txt");
    println!("cargo:rerun-if-changed=build.rs");
    let lib = if let Some(directory) = std::env::var_os("ZLINKER_WOLFSSL_LIB_DIR") {
        directory.into()
    } else {
        let source = Path::new("third_party/wolfssl");
        assert!(
            source.join("CMakeLists.txt").is_file(),
            "initialize third_party/wolfssl with git submodule update --init"
        );
        let mut cmake = cmake::Config::new(source);
        for (option, value) in [
            ("BUILD_SHARED_LIBS", "OFF"),
            ("WOLFSSL_EXAMPLES", "no"),
            ("WOLFSSL_CRYPT_TESTS", "no"),
            ("WOLFSSL_X86_64_BUILD_ASM", "no"),
            ("WOLFSSL_TLS13", "yes"),
            ("WOLFSSL_DTLS", "yes"),
            ("WOLFSSL_DTLS13", "yes"),
            ("WOLFSSL_DTLS_MTU", "yes"),
            ("WOLFSSL_TLSV12", "no"),
            ("WOLFSSL_OLD_TLS", "no"),
            ("WOLFSSL_SSLV3", "no"),
            ("WOLFSSL_TLSV10", "no"),
            ("WOLFSSL_CURVE25519", "yes"),
            ("WOLFSSL_MLKEM", "yes"),
            ("WOLFSSL_PQC_HYBRIDS", "yes"),
            ("WOLFSSL_AESGCM", "yes"),
            ("WOLFSSL_SHA384", "yes"),
            ("WOLFSSL_CHACHA", "yes"),
            ("WOLFSSL_POLY1305", "yes"),
            ("WOLFSSL_OPENSSLEXTRA", "yes"),
        ] {
            cmake.define(option, value);
        }
        if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
            cmake.define("CMAKE_MSVC_RUNTIME_LIBRARY", "MultiThreadedDLL");
        }
        cmake.profile("Release").build().join("lib")
    };
    println!("cargo:rustc-link-search=native={}", lib.display());
    println!("cargo:rustc-link-lib=static=wolfssl");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        for system in ["ws2_32", "crypt32", "advapi32"] {
            println!("cargo:rustc-link-lib={system}");
        }
    }
}
