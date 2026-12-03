//! The `nocal` binary. Everything is in the library; see `lib.rs`.

fn main() {
    let argv: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    let env: nocal::config::Env = std::env::vars_os()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.to_string_lossy().into_owned(),
            )
        })
        .collect();
    // Parsing and printing JSON recurse once per level, and an API body may
    // nest up to js::MAX_JSON_DEPTH levels. The main thread's 8 MB is not
    // enough for that in every build, so run on a thread with more. The
    // stack is reserved, not used, until it is needed.
    let code = std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || nocal::run(&argv, env))
        .expect("start the main thread")
        .join()
        .unwrap_or(1);
    std::process::exit(code);
}
