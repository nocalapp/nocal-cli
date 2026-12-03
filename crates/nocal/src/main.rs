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
    // If the thread cannot start, run here: only very deep JSON needs it.
    let run = std::sync::Arc::new((argv, env));
    let shared = run.clone();
    let code = match std::thread::Builder::new()
        .stack_size(256 << 20)
        .spawn(move || nocal::run(&shared.0, shared.1.clone()))
    {
        Ok(handle) => handle.join().unwrap_or(1),
        Err(_) => nocal::run(&run.0, run.1.clone()),
    };
    std::process::exit(code);
}
