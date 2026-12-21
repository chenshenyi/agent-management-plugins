//! 側欄篩選：回答哪些 repo 與 worktree 的根目錄有 README。

use am_plugin_sdk::{Request, Response, run};

fn handle(request: Request) -> Response {
    let readme = ["README.md", "README", "readme.md"];
    let matches = request.targets.into_iter().filter(|target| readme.iter().any(|name| target.path.join(name).is_file()));
    Response { matches: matches.map(|target| target.path).collect(), ..Response::default() }
}

fn main() -> std::process::ExitCode {
    run(handle)
}
