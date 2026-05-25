use xshell::{Shell, cmd};

pub fn ssh_exec(sh: &Shell, host: &str, command: &str) -> Result<(), Box<dyn std::error::Error>> {
    cmd!(sh, "ssh {host} ONCE_REDUCED_MOTION=true {command}").run()?;
    Ok(())
}