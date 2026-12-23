fn main() {
    tonic_prost_build::configure()
        .build_server(std::env::var_os("CARGO_FEATURE_SERVER").is_some())
        .generate_default_stubs(true)
        .compile_protos(&["proto/started_service.proto", "proto/extended_service.proto"], &["proto"])
        .expect("compile core service protos");
}
