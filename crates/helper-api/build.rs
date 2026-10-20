fn main() {
    tonic_prost_build::configure().compile_protos(&["proto/helper.proto"], &["proto"]).expect("compile helper.proto");
}
