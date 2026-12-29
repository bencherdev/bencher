use std::net::IpAddr;

use http::HeaderMap;

use super::Relay;

/// The reader's IP address, for every per-IP limit: as the relay forwards it on a relayed
/// request, and otherwise as the request's proxy headers name it.
pub(super) fn remote_ip(headers: &HeaderMap, relay: &Relay) -> Option<IpAddr> {
    if relay.is_relayed(headers.get(bencher_json::RELAY_SECRET))
        && let ip @ Some(_) = relayed_ip(headers)
    {
        return ip;
    }

    // https://fly.io/docs/networking/request-headers/#fly-client-ip
    if let ip @ Some(_) = headers
        .get("Fly-Client-IP")
        .or_else(|| headers.get("fly-client-ip"))
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.parse().ok())
    {
        return ip;
    }

    // https://fly.io/docs/networking/request-headers/#x-forwarded-for
    if let ip @ Some(_) = headers
        .get("X-Forwarded-For")
        .or_else(|| headers.get("x-forwarded-for"))
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(',').map(str::trim).find(|s| !s.is_empty()))
        .and_then(|s| s.parse().ok())
    {
        return ip;
    }

    None
}

/// The reader's address as the relay forwards it, only when the request names exactly one.
fn relayed_ip(headers: &HeaderMap) -> Option<IpAddr> {
    let mut values = headers.get_all(bencher_json::RELAY_CLIENT_IP).iter();
    let (Some(value), None) = (values.next(), values.next()) else {
        return None;
    };
    value.to_str().ok().and_then(|s| s.trim().parse().ok())
}

#[cfg(test)]
mod tests {
    use std::net::IpAddr;

    use bencher_json::Secret;
    use http::{HeaderMap, HeaderValue};

    use super::{super::Relay, remote_ip};

    // A relayed request that names no reader, or more than one, is read as any other.
    #[test]
    fn relayed_ip_is_read_only_when_relayed() {
        let secret: Secret = "relay-secret".parse().unwrap();
        let relay = Relay::new(Some(&secret));
        let reader: IpAddr = "203.0.113.7".parse().unwrap();
        let edge: IpAddr = "198.51.100.1".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            bencher_json::RELAY_CLIENT_IP,
            HeaderValue::from_static("203.0.113.7"),
        );
        headers.insert("Fly-Client-IP", HeaderValue::from_static("198.51.100.1"));
        assert_eq!(remote_ip(&headers, &relay), Some(edge));

        headers.insert(
            bencher_json::RELAY_SECRET,
            HeaderValue::from_static("relay-secret"),
        );
        assert_eq!(remote_ip(&headers, &relay), Some(reader));

        headers.append(
            bencher_json::RELAY_CLIENT_IP,
            HeaderValue::from_static("203.0.113.8"),
        );
        assert_eq!(remote_ip(&headers, &relay), Some(edge));

        headers.remove(bencher_json::RELAY_CLIENT_IP);
        assert_eq!(remote_ip(&headers, &relay), Some(edge));
    }
}
