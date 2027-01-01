fn main() {
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/tinyflow.ico");
        res.set("ProductName", "TinyFlow");
        res.set("FileDescription", "TinyFlow — Local Speech-to-Text Dictation");
        res.set("LegalCopyright", "Apache-2.0");
        let _ = res.compile();
    }
}
