fn main() {
    println!(
        "incus-ui {} (protocol {})",
        env!("CARGO_PKG_VERSION"),
        protocol::PROTOCOL_VERSION
    );
}
