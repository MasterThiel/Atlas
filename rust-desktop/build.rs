fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=../desktop/Atlas.ico");
    winresource::WindowsResource::new()
        .set_icon("../desktop/Atlas.ico")
        .set("ProductName", "Atlas")
        .set("FileDescription", "Atlas")
        .compile()
}
