fn main() {
    println!("cargo:rerun-if-changed=proto/clouddrive.proto");
    tonic_prost_build::configure()
        .build_server(false)
        .build_client(true)
        .compile_protos(&["proto/clouddrive.proto"], &["proto", "/usr/include"])
        .expect("failed to compile proto/clouddrive.proto");
}
