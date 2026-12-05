//! Gives the Windows executable its icon and file description.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    #[cfg(windows)]
    {
        let mut resource = winresource::WindowsResource::new();
        resource
            .set_icon("../../assets/icon.ico")
            .set("ProductName", "SuperTéléchargeur")
            .set("FileDescription", "SuperTéléchargeur");
        if let Err(error) = resource.compile() {
            // The app works without its icon; a missing resource compiler
            // should not stop the build.
            println!("cargo:warning=no icon embedded: {error}");
        }
    }
}
