fn main() {
    println!("cargo:rerun-if-changed=../include/villagesql/abi/types.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/ping.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/sys_var.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/status_var.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/keyring.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/thread_worker.h");
    println!("cargo:rerun-if-changed=../include/villagesql/abi/preview/sql_query.h");

    #[cfg(feature = "regenerate-bindings")]
    regenerate();
}

#[cfg(feature = "regenerate-bindings")]
fn regenerate() {
    use std::path::PathBuf;

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let include_dir = manifest_dir.parent().unwrap().join("include");
    let out_dir = manifest_dir.join("src/bindings");
    std::fs::create_dir_all(out_dir.join("preview")).expect("create bindings dir");

    let headers = [
        ("villagesql/abi/types.h", "types.rs"),
        ("villagesql/abi/preview/ping.h", "preview/ping.rs"),
        ("villagesql/abi/preview/sys_var.h", "preview/sys_var.rs"),
        (
            "villagesql/abi/preview/status_var.h",
            "preview/status_var.rs",
        ),
        ("villagesql/abi/preview/keyring.h", "preview/keyring.rs"),
        (
            "villagesql/abi/preview/thread_worker.h",
            "preview/thread_worker.rs",
        ),
        ("villagesql/abi/preview/sql_query.h", "preview/sql_query.rs"),
    ];

    for (header, out_file) in headers {
        let mut builder = bindgen::Builder::default()
            .header(include_dir.join(header).to_str().unwrap())
            .clang_arg(format!("-I{}", include_dir.display()))
            .clang_arg("-x")
            .clang_arg("c++")
            .clang_arg("-std=c++17")
            .allowlist_type("vef_.*")
            .allowlist_type("VEF_.*")
            .allowlist_var("VEF_.*")
            .parse_callbacks(Box::new(bindgen::CargoCallbacks::new()));

        // A preview header that includes types.h, such as ping.h for its slot
        // header, would otherwise emit every type of types.h again. types.rs
        // already defines them in the same module.
        if out_file != "types.rs" {
            builder = builder.blocklist_file(".*/types\\.h");
        }

        // types.h only forward-declares the slot sub-structs, which their
        // feature headers define. Skip them here so the two include!s don't
        // collide.
        if out_file == "types.rs" {
            builder = builder.blocklist_type("vef_ping_service_t");
        }

        // sql_query.h only forward-declares vef_thread_handle_t, since its
        // already defined by thread_worker.rs. Skip it here so the two
        // include!s don't collide.
        if out_file == "preview/sql_query.rs" {
            builder = builder.blocklist_type("vef_thread_handle_t");
        }
        let bindings = builder.generate().expect("Unable to generate bindings");
        bindings
            .write_to_file(out_dir.join(out_file))
            .expect("Couldn't write bindings");
    }
}
