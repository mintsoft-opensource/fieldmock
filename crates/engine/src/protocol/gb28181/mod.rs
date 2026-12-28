use crate::protocol::{Field, Meta, Protocol, Support};

pub struct Gb28181;

impl Protocol for Gb28181 {
    fn meta(&self) -> Meta {
        Meta::new("gb28181", "GB/T 28181", "gb28181", Support::Partial)
            .client("127.0.0.1:5060")
            .field(Field::select("sip", "SIP transport", &["udp", "tcp"]))
            .field(Field::text("deviceId", "Device id", "34020000001320000001").help("20 digits"))
            .field(Field::text("serverId", "Platform id", "34020000002000000001"))
            .field(Field::text("password", "Password", "").help("Stored as plain text in workspace.yaml"))
            .field(Field::number("keepaliveSec", "Keep-alive (s)", 60.0, 5.0, 3600.0))
            .address("status or alarm field name", &["Online", "Status", "Alarm.Priority"])
            .note("SIP signalling only: REGISTER with digest authentication, keep-alive, and answers to Catalog, DeviceInfo and DeviceStatus queries, alarm notification. No media streams (INVITE is refused), no playback, no PTZ")
    }
}
