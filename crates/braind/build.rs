//! Codegen for the feature-gated gRPC spike (plan/braind-next item 3).
//! Without the `grpc` feature this is a no-op and the default build is
//! exactly what it was before the spike.

fn main() {
    println!("cargo:rerun-if-changed=proto/braind.proto");
    #[cfg(feature = "grpc")]
    tonic_prost_build::configure()
        .compile_protos(&["proto/braind.proto"], &["proto"])
        .expect("compile braind.v1 proto");
}
