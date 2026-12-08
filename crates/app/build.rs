fn main() {
    println!("cargo:rerun-if-changed=../../assets/manul.ico");
    println!("cargo:rerun-if-changed=../../assets/manul-private.ico");
    #[cfg(windows)]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon_with_id("../../assets/manul.ico", "1");
        res.set_icon_with_id("../../assets/manul-private.ico", "2");
        res.set("ProductName", "Manul");
        res.set("FileDescription", "Manul");
        res.set("InternalName", "manul");
        res.set("OriginalFilename", "manul.exe");
        res.compile().expect("failed to compile Windows resources");
    }
}
