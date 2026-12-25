fn main() {
    let lib = pkg_config::Config::new()
        .probe("libass")
        .expect("libass-dev is required to build subrs-diff-test");
    for path in lib.include_paths {
        println!("cargo:rustc-env=LIBASS_INCLUDE_DIR={}", path.display());
    }
}
