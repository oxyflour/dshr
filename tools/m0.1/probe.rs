use std::{
    env,
    error::Error,
    io::Write,
    process::{Command, Stdio},
};

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [node, script, install_directory] = args.as_slice() else {
        return Err("usage: probe <node> <session-title.mjs> <dsh-install-directory>".into());
    };

    let mut child = Command::new(node)
        .arg(script)
        .arg(install_directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;

    writeln!(
        child.stdin.take().ok_or("missing Node stdin")?,
        "{}",
        r#"{"id":1,"op":"verify-session-title","title":"  M0.1   original plugin  "}"#
    )?;

    let output = child.wait_with_output()?;
    if !output.status.success() {
        return Err(format!("Node lifecycle probe failed: {}", output.status).into());
    }

    // The Node assertions own the detailed checks; this verifies the fixed smoke-test reply.
    let reply = String::from_utf8(output.stdout)?;
    if reply.lines().count() != 1
        || !reply.starts_with(r#"{"id":1,"packages":{"#)
        || !reply.contains(r#""renamed":"M0.1 original plugin""#)
        || !reply.trim_end().ends_with(r#""reloaded":true}"#)
    {
        return Err(format!("unexpected Node lifecycle reply: {reply}").into());
    }

    print!("{reply}");
    Ok(())
}
