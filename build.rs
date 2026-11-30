fn main() {
    #[cfg(feature = "tune-history-rpc")]
    {
        let protoc = protoc_bin_vendored::protoc_bin_path().expect("vendored protoc");
        let descriptor = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap())
            .join("tune_history_descriptor.bin");
        let mut config = prost_build::Config::new();
        config.protoc_executable(protoc);
        tonic_build::configure()
            .file_descriptor_set_path(descriptor)
            .compile_protos_with_config(config, &["proto/tune_history.proto"], &["proto"])
            .expect("compile the TUNE history query interface");
    }
}
