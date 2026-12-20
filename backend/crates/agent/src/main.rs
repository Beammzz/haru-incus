fn main() {
    println!(
        "incus-ui-agent {} (protocol {})",
        env!("CARGO_PKG_VERSION"),
        protocol::PROTOCOL_VERSION
    );
}
