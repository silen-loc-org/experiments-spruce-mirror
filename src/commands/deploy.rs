use crate::config::read_spruce_config;
use crate::ssh;
use xshell::Shell;

pub fn deploy(host_override: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    let sh = Shell::new()?;
    let config = read_spruce_config()?;

    let host = host_override.or(config.host).ok_or(
        "No VPS host configured. Add 'host = \"user@hostname\"' to [spruce] section in Cargo.toml or use --host",
    )?;

    let full_image = format!(
        "{}/{}:{}",
        config.namespace, config.project_name, config.version
    );

    let app_host = match &config.domain {
        Some(domain) => format!("{}.{}", config.project_name, domain),
        None => format!("{}.localhost", config.project_name),
    };

    println!("Updating {} on {}...", full_image, host);
    ssh::ssh_exec(&sh, &host, &format!("once update {app_host} --image {full_image}"))?;
    println!("[OK] Updated {} on {}", full_image, host);

    Ok(())
}