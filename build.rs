fn main() {
    #[cfg(windows)]
    {
        println!("cargo:rerun-if-changed=src/recorder.ico");
        winresource::WindowsResource::new()
            .set_icon("src/recorder.ico")
            .set("ProductName", "Screen Recorder")
            .set("FileDescription", "Screen Recorder")
            .compile()
            .expect("Failed to embed the Screen Recorder icon");
    }
}
