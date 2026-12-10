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
        // TaskDialogIndirect (download guard, CSV prompt) only exists in
        // comctl32 v6, which Windows loads only for an exe that asks for it.
        res.set_manifest(
            r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#,
        );
        res.compile().expect("failed to compile Windows resources");
    }
}
