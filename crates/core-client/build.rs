fn main() {
    tonic_prost_build::configure()
        .build_server(false)
        .compile_protos(&["proto/started_service.proto"], &["proto"])
        .expect("compile started_service.proto");
}
