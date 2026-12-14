//! Embeds the icon, version resource and application manifest into the executable.

fn main() {
    println!("cargo:rerun-if-changed=assets/clipsieve.ico");
    println!("cargo:rerun-if-changed=build.rs");

    // Only Windows has a resource section; the other targets simply skip it.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/clipsieve.ico");
    res.set("ProductName", "ClipSieve");
    res.set("FileDescription", "ClipSieve 重复视频与片段查找");
    res.set("LegalCopyright", "MIT OR Apache-2.0");
    res.set("OriginalFilename", "clipsieve-gui.exe");
    // Per-monitor-v2 DPI awareness. Without it Windows bitmap-stretches the window on a
    // scaled display and every glyph goes soft; with it egui receives the real
    // pixels_per_point and draws at native resolution.
    //
    // The manifest deliberately says nothing about elevation, for the reasons at the
    // bottom of this file.
    res.set_manifest(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="ClipSieve" version="0.2.0.0" processorArchitecture="*"/>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <activeCodePage xmlns="http://schemas.microsoft.com/SMI/2019/WindowsSettings">UTF-8</activeCodePage>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#,
    );
    if let Err(e) = res.compile() {
        // A missing resource compiler must not stop the build: the window still works
        // with the default icon, and saying so beats failing the whole compile.
        println!("cargo:warning=cannot embed the Windows resources: {e}");
    }

    // Elevation is not declared here. A manifest applies to every target of the package,
    // and a test or example binary that requests elevation cannot be started by cargo at
    // all ("The requested operation requires elevation", os error 740). Merging a second
    // manifest snippet that disagrees about the requested level also makes mt.exe fail
    // with c1010001. The window therefore elevates itself at start up; see cs_elevate.
}
