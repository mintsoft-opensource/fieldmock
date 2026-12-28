use crate::protocol::{Meta, Protocol, Support};

pub struct Http;

impl Protocol for Http {
    fn meta(&self) -> Meta {
        Meta::new("http", "HTTP JSON", "http", Support::Full)
            .tcp(80, 8080)
            .address("path", &["/api/temperature", "/api/line1/speed"])
            .note("GET returns the value as JSON, PUT and POST write it, GET on a parent path returns every point below it. No TLS, no authentication")
    }
}
