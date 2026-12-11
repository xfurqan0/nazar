//! The third test of `packages/core/test/liveness.test.ts`. The child process spawned here
//! is this test's own: no Claude Code session is ever probed, listed or ended.

use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

use nazar_core::liveness::is_pid_alive;

fn long_lived_child() -> std::process::Child {
    // One process with no children of its own, so killing it leaves nothing behind.
    let mut command = if cfg!(windows) {
        let mut command = Command::new("ping");
        command.args(["-n", "60", "127.0.0.1"]);
        command
    } else {
        let mut command = Command::new("sleep");
        command.arg("60");
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("a child process")
}

#[test]
fn a_child_process_is_alive_until_it_ends_then_it_is_not() {
    let mut child = long_lived_child();
    let pid = child.id();
    assert!(is_pid_alive(pid));

    child.kill().expect("the child can be ended");
    child.wait().expect("the child is reaped");
    // On Windows the handle `child` still holds keeps the process object, and the pid,
    // alive: this is the case the exit-code check exists for.
    for _ in 0..50 {
        if !is_pid_alive(pid) {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !is_pid_alive(pid),
        "the pid should be gone once the child has exited"
    );
    drop(child);
}
