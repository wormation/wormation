//! IP address lists and the caller's address behind trusted proxies.

use std::{
    net::{IpAddr, SocketAddr},
    str::FromStr,
};

use ipnet::{IpNet, Ipv4Net};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const MAX_ENTRIES: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
struct Range {
    /// As entered, so that forms and comparisons show the same text.
    text: String,
    first: IpAddr,
    last: IpAddr,
}

/// Single addresses, CIDR ranges and inclusive `start-end` ranges.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressList(Vec<Range>);

#[derive(thiserror::Error, Debug, PartialEq, Eq)]
pub enum AddressError {
    #[error("enter at most {MAX_ENTRIES} IP addresses or ranges")]
    TooMany,
    #[error(
        "`{0}` is not an IP address or range; use 203.0.113.10, 203.0.113.0/24 or 203.0.113.10-203.0.113.20"
    )]
    Invalid(String),
    #[error("`{0}` is not the first address of the range; use `{1}`")]
    HostBits(String, IpNet),
    #[error("`{0}` must start with the lower address and use one IP version")]
    Order(String),
    #[error("`{0}` covers every address; leave the list empty instead")]
    Everything(String),
}

fn network(net: IpNet) -> IpNet {
    if let IpNet::V6(v6) = net
        && let Some(v4) = v6.addr().to_ipv4_mapped()
        && let Some(prefix) = v6.prefix_len().checked_sub(96)
        && let Ok(mapped) = Ipv4Net::new(v4, prefix)
    {
        return mapped.into();
    }
    net
}

impl FromStr for Range {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let invalid = || AddressError::Invalid(text.into());
        let address = |value: &str| {
            value
                .trim()
                .parse::<IpAddr>()
                .map(|ip| ip.to_canonical())
                .map_err(|_| invalid())
        };
        let (first, last) = if text.contains('/') {
            let net = network(text.parse().map_err(|_| invalid())?);
            if net.addr() != net.network() {
                return Err(AddressError::HostBits(text.into(), net.trunc()));
            }
            (net.network(), net.broadcast())
        } else if let Some((first, last)) = text.split_once('-') {
            let (first, last) = (address(first)?, address(last)?);
            if first.is_ipv4() != last.is_ipv4() || first > last {
                return Err(AddressError::Order(text.into()));
            }
            (first, last)
        } else {
            let ip = address(text)?;
            (ip, ip)
        };
        let everything = match (first, last) {
            (IpAddr::V4(first), IpAddr::V4(last)) => first.to_bits() == 0 && last.to_bits() == !0,
            (IpAddr::V6(first), IpAddr::V6(last)) => first.to_bits() == 0 && last.to_bits() == !0,
            _ => false,
        };
        if everything {
            return Err(AddressError::Everything(text.into()));
        }
        Ok(Self {
            text: text.into(),
            first,
            last,
        })
    }
}

impl AddressList {
    pub fn parse<'a>(entries: impl IntoIterator<Item = &'a str>) -> Result<Self, AddressError> {
        let mut ranges: Vec<Range> = Vec::new();
        let entries = entries
            .into_iter()
            .map(str::trim)
            .filter(|entry| !entry.is_empty());
        for (index, entry) in entries.enumerate() {
            if index == MAX_ENTRIES {
                return Err(AddressError::TooMany);
            }
            let range: Range = entry.parse()?;
            if !ranges
                .iter()
                .any(|known| (known.first, known.last) == (range.first, range.last))
            {
                ranges.push(range);
            }
        }
        Ok(Self(ranges))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        // `IpAddr` orders IPv4 before IPv6, so mixed families never match.
        self.0
            .iter()
            .any(|range| range.first <= ip && ip <= range.last)
    }

    pub fn entries(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(|range| range.text.as_str())
    }
}

/// One entry per line or separated by commas.
impl FromStr for AddressList {
    type Err = AddressError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text.split([',', '\n']))
    }
}

impl Serialize for AddressList {
    fn serialize<S: Serializer>(&self, output: S) -> Result<S::Ok, S::Error> {
        output.collect_seq(self.entries())
    }
}

impl<'de> Deserialize<'de> for AddressList {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(
            untagged,
            expecting = "allowed IP addresses must be text or a list of text"
        )]
        enum Input {
            List(Vec<String>),
            Text(String),
            Empty(()),
        }
        match Input::deserialize(input)? {
            Input::List(list) => Self::parse(list.iter().map(String::as_str)),
            Input::Text(text) => text.parse(),
            Input::Empty(()) => Ok(Self::default()),
        }
        .map_err(serde::de::Error::custom)
    }
}

fn forwarded(entry: &str) -> Option<IpAddr> {
    let entry = entry.trim();
    entry
        .parse::<IpAddr>()
        .or_else(|_| entry.parse::<SocketAddr>().map(|address| address.ip()))
        .ok()
        .or_else(|| {
            entry
                .strip_prefix('[')?
                .strip_suffix(']')?
                .parse::<std::net::Ipv6Addr>()
                .ok()
                .map(IpAddr::from)
        })
        .map(|ip| ip.to_canonical())
}

/// The original caller, given the TCP peer and all `X-Forwarded-For` lines in
/// order. Everything left of the first untrusted address can be forged, so it
/// is never read. `None` means that a trusted proxy sent an unusable entry.
pub fn client<'a, I>(peer: IpAddr, lines: I, trusted: &AddressList) -> Option<IpAddr>
where
    I: IntoIterator<Item = &'a [u8]>,
    I::IntoIter: DoubleEndedIterator,
{
    let mut client = peer.to_canonical();
    if !trusted.contains(client) {
        return Some(client);
    }
    for line in lines.into_iter().rev() {
        for entry in line.rsplit(|byte| *byte == b',') {
            client = forwarded(std::str::from_utf8(entry).ok()?)?;
            if !trusted.contains(client) {
                return Some(client);
            }
        }
    }
    Some(client)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(text: &str) -> AddressList {
        text.parse().unwrap()
    }

    fn ip(text: &str) -> IpAddr {
        text.parse().unwrap()
    }

    #[test]
    fn matches_addresses_networks_and_inclusive_ranges() {
        let allowed = list(
            "203.0.113.10, 198.51.100.0/24\n192.0.2.5 - 192.0.2.7\n\n2001:db8::/48,2001:db9::1-2001:db9::3,::ffff:10.0.0.0/120",
        );
        for yes in [
            "203.0.113.10",
            "::ffff:203.0.113.10",
            "198.51.100.0",
            "198.51.100.255",
            "192.0.2.5",
            "192.0.2.7",
            "2001:db8:0:ffff::1",
            "2001:db9::3",
            "10.0.0.255",
        ] {
            assert!(allowed.contains(ip(yes)), "{yes}");
        }
        for no in [
            "203.0.113.11",
            "198.51.101.0",
            "192.0.2.4",
            "192.0.2.8",
            "2001:db8:1::1",
            "2001:db9::4",
            "10.0.1.0",
            "::1",
        ] {
            assert!(!allowed.contains(ip(no)), "{no}");
        }
    }

    #[test]
    fn rejects_unclear_entries_and_names_them() {
        for entry in [
            "example.com",
            "203.0.113.256",
            "203.0.113.0/33",
            "203.0.113.7/24",
            "203.0.113.9-203.0.113.1",
            "203.0.113.1-2001:db8::1",
            "203.0.113.1-",
            "0.0.0.0/0",
            "::/0",
            "0.0.0.0-255.255.255.255",
            "::ffff:0:0/96",
            "{{ $env.IP }}",
        ] {
            let error = entry.parse::<AddressList>().unwrap_err().to_string();
            assert!(error.contains(entry), "{error}");
        }
        let many = |count: u8| {
            (0..count)
                .map(|n| format!("10.0.0.{n}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(list(&many(100)).entries().count(), 100);
        assert_eq!(many(101).parse::<AddressList>(), Err(AddressError::TooMany));
    }

    #[test]
    fn accepts_text_and_lists_and_keeps_the_entered_form() {
        let text: AddressList =
            serde_json::from_value(serde_json::json!("2001:DB8::1, 2001:db8::1\n10.0.0.1"))
                .unwrap();
        let stored = serde_json::to_value(&text).unwrap();
        assert_eq!(stored, serde_json::json!(["2001:DB8::1", "10.0.0.1"]));
        assert_eq!(serde_json::from_value::<AddressList>(stored).unwrap(), text);
        for empty in [
            serde_json::json!(" \n,"),
            serde_json::json!([]),
            serde_json::json!(null),
        ] {
            assert!(
                serde_json::from_value::<AddressList>(empty)
                    .unwrap()
                    .is_empty()
            );
        }
        assert!(serde_json::from_value::<AddressList>(serde_json::json!(7)).is_err());
    }

    #[test]
    fn only_trusted_proxies_can_name_the_client() {
        let trusted = list("10.0.0.0/8, 2001:db8:ffff::/48");
        let resolve = |peer: &str, lines: &[&str]| {
            client(ip(peer), lines.iter().map(|line| line.as_bytes()), &trusted)
        };
        let caller = Some(ip("203.0.113.10"));
        // A direct caller cannot forge its address.
        assert_eq!(resolve("203.0.113.10", &["198.51.100.7"]), caller);
        assert_eq!(
            client(ip("10.0.0.5"), [&b"203.0.113.10"[..]], &list("")),
            Some(ip("10.0.0.5"))
        );
        for lines in [
            &["203.0.113.10"][..],
            &["198.51.100.7, 203.0.113.10, 10.0.0.9"],
            &["198.51.100.7", "203.0.113.10", "10.0.0.9"],
            &["not-an-address, 203.0.113.10:4711"],
            &["::ffff:203.0.113.10,[2001:db8:ffff::1]:443"],
        ] {
            assert_eq!(resolve("::ffff:10.0.0.5", lines), caller, "{lines:?}");
        }
        assert_eq!(
            resolve("10.0.0.5", &["[2001:db8::1]"]),
            Some(ip("2001:db8::1"))
        );
        assert_eq!(resolve("10.0.0.5", &[]), Some(ip("10.0.0.5")));
        assert_eq!(
            resolve("10.0.0.5", &["10.0.0.1, 10.0.0.2"]),
            Some(ip("10.0.0.1"))
        );
        for lines in [&["203.0.113.10, unknown"][..], &["203.0.113.10,"], &[""]] {
            assert_eq!(resolve("10.0.0.5", lines), None, "{lines:?}");
        }
    }
}
