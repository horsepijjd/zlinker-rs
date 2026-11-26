use std::collections::BTreeMap;
use std::fmt::{self, Write};
use std::path::Path;
use std::sync::{Arc, OnceLock};

// Named keys stay stable when the default English wording changes. Arguments
// are numbered so an operator can rearrange them in the translated message.
#[derive(Clone)]
pub struct Messages(Arc<BTreeMap<String, String>>);

impl Default for Messages {
    fn default() -> Self {
        static DEFAULTS: OnceLock<Arc<BTreeMap<String, String>>> = OnceLock::new();
        Self(DEFAULTS.get_or_init(|| {
            Arc::new(parse(include_str!("../messages.properties.example")).expect("embedded messages"))
        }).clone())
    }
}

impl Messages {
    pub fn read(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let mut result = Self::default();
        let defaults = Arc::make_mut(&mut result.0);
        for (key, value) in parse(&std::fs::read_to_string(path)?)? {
            let default = defaults.get_mut(&key).ok_or_else(|| format!("unknown message {key}"))?;
            if slots(&value).any(|n| !slots(default).any(|known| known == n)) {
                return Err(format!("unknown argument in message {key}").into());
            }
            *default = value;
        }
        Ok(result)
    }

    pub fn text(&self, key: &str) -> &str {
        &self.0[key]
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    pub fn render(&self, key: &str, args: &[&dyn fmt::Display]) -> String {
        let mut rest = self.text(key);
        let mut message = String::new();
        while let Some((before, tail)) = rest.split_once('{') {
            message.push_str(before);
            if let Some((slot, after)) = tail.split_once('}') {
                if let Some(value) = slot.parse::<usize>().ok().and_then(|n| args.get(n)) {
                    let _ = write!(message, "{value}");
                    rest = after;
                    continue;
                }
            }
            message.push('{');
            rest = tail;
        }
        message.push_str(rest);
        message
    }
}

fn slots(s: &str) -> impl Iterator<Item = usize> + '_ {
    s.split('{').skip(1).filter_map(|tail| tail.split_once('}')?.0.parse().ok())
}

fn parse(s: &str) -> Result<BTreeMap<String, String>, String> {
    let mut map = BTreeMap::new();
    for (index, line) in s.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let invalid = || format!("invalid message on line {} (expected key=printable ASCII text)", index + 1);
        let (key, value) = line.split_once('=').ok_or_else(invalid)?;
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() || !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._".contains(&b))
            || value.len() > 255 || !value.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
        {
            return Err(invalid());
        }
        if map.insert(key.into(), value.into()).is_some() {
            return Err(format!("duplicate message {key}"));
        }
    }
    Ok(map)
}
