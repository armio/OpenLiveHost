//! A scanner process on its own, for the tests and for trying a plugin by
//! hand: `olh-scan-worker --olh-scan-worker < tasks.json`. The app and the
//! command line serve as scanners themselves.

fn main() {
    olh_plugins::scanner::serve_if_worker();
    eprintln!(
        "usage: olh-scan-worker {} < tasks.json",
        olh_plugins::scanner::WORKER_FLAG
    );
    std::process::exit(2);
}
