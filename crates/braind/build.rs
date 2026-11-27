//! Codegen for the feature-gated gRPC front-end (plan/braind-next item 5).
//! Without the `grpc` feature this is a no-op and the default build has
//! no tonic in its graph at all.

fn main() {
    println!("cargo:rerun-if-changed=proto/braind.proto");
    #[cfg(feature = "grpc")]
    tonic_prost_build::configure()
        .compile_protos(&["proto/braind.proto"], &["proto"])
        .expect("compile braind.v1 proto");
}
