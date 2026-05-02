use clap::{Parser, Subcommand};
use inquire::Text;
use std::fs;
use std::path::Path;
use xshell::{Shell, cmd};

#[derive(Parser)]
#[command(name = "spruce")]
#[command(about = "A CLI tool to build and push Docker images for Rust projects")]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize the project with a Dockerfile and [spruce] section in Cargo.toml
    Init {
        /// Docker namespace/username (optional, will prompt if not provided)
        #[arg(short, long)]
        namespace: Option<String>,
    },
    /// Build the Docker image using mode from Cargo.toml [spruce] section
    Build,
    /// Push the Docker image to the registry
    Push,
    /// Change the version bump mode in Cargo.toml
    Mode {
        /// The mode to set: alpha, beta, or normal
        mode: String,
    },
    /// Build, commit, git push, and push Docker image in one command
    Release,
    /// Deploy the latest image on the VPS via once
    Deploy {
        /// Override the host from Cargo.toml (user@hostname)
        #[arg(short, long)]
        host: Option<String>,
    },
    /// Manage applications on the VPS via SSH
    Remote {
        #[command(subcommand)]
        command: RemoteCommands,
    },
}

#[derive(Subcommand)]
enum RemoteCommands {
    /// List installed applications on the VPS
    Ls,
    /// Start an application on the VPS
    Start {
        /// Hostname of the application (as configured in once)
        app_host: String,
    },
    /// Stop an application on the VPS
    Stop {
        /// Hostname of the application (as configured in once)
        app_host: String,
    },
    /// Remove an application from the VPS
    Remove {
        /// Hostname of the application (as configured in once)
        app_host: String,
        /// Also remove the application data volume
        #[arg(long)]
        remove_data: bool,
    },
    /// Update settings or image for a deployed application
    Update {
        /// Hostname of the application (as configured in once)
        app_host: String,
        /// New image to deploy
        #[arg(long)]
        image: Option<String>,
    },
    /// Backup an application on the VPS
    Backup {
        /// Hostname of the application (as configured in once)
        app_host: String,
        /// Filename for the backup
        filename: String,
    },
}

/// Generate Dockerfile content based on includes list
fn generate_dockerfile(
    project_name: &str,
    includes: &[String],
    additional_tools: &[String],
    runtime_deps: &[String],
) -> String {
    let mut dockerfile = String::new();

    // Base builder stage with cargo-chef
    dockerfile.push_str("# Base builder stage with cargo-chef for dependency caching\n");
    dockerfile.push_str("FROM rust:slim-bookworm AS base-builder\n\n");
    dockerfile.push_str("WORKDIR /app\n\n");
    dockerfile.push_str("# Install cargo-chef for dependency caching\n");
    dockerfile.push_str("RUN cargo install cargo-chef\n\n");
    dockerfile.push_str("# Install system dependencies\n");
    dockerfile.push_str("RUN apt-get update && apt-get install -y \\\n");
    dockerfile.push_str("    pkg-config \\\n");
    dockerfile.push_str("    libssl-dev \\\n");

    // Add additional tools to build stage
    for tool in additional_tools {
        dockerfile.push_str(&format!("    {} \\\n", tool));
    }

    dockerfile.push_str("    && rm -rf /var/lib/apt/lists/*\n\n");

    // Planner stage - generates recipe.json
    dockerfile.push_str("# Planner stage - analyzes dependencies\n");
    dockerfile.push_str("FROM base-builder AS planner\n\n");
    dockerfile.push_str("COPY . .\n");
    dockerfile.push_str("RUN cargo chef prepare --recipe-path recipe.json\n\n");

    // Builder stage - caches dependencies separately
    dockerfile.push_str("# Builder stage - builds with cached dependencies\n");
    dockerfile.push_str("FROM base-builder AS builder\n\n");
    dockerfile
        .push_str("# Copy dependency recipe (cached layer if dependencies haven't changed)\n");
    dockerfile.push_str("COPY --from=planner /app/recipe.json recipe.json\n\n");
    dockerfile.push_str("# Build dependencies (cached if recipe.json is unchanged)\n");
    dockerfile.push_str("RUN cargo chef cook --release --recipe-path recipe.json\n\n");

    // Copy each included file/directory
    if !includes.is_empty() {
        dockerfile.push_str("# Copy source files (invalidates cache only when source changes)\n");
        for item in includes {
            dockerfile.push_str(&format!("COPY {} ./{}\n", item, item));
        }
        dockerfile.push_str("\n");
    }

    // Also copy Cargo.toml and Cargo.lock if not in includes
    dockerfile.push_str("# Copy dependency files\n");
    dockerfile.push_str("COPY Cargo.toml Cargo.lock ./\n\n");

    // Build the project
    dockerfile.push_str("# Build the project (only compiles project code, not dependencies)\n");
    dockerfile.push_str("RUN cargo build --release\n\n");

    // Runtime stage
    dockerfile.push_str("# Runtime stage\n");
    dockerfile.push_str("FROM debian:bookworm-slim\n\n");
    dockerfile.push_str("WORKDIR /app\n\n");
    dockerfile.push_str("# Install runtime dependencies\n");
    dockerfile.push_str("RUN apt-get update && apt-get install -y \\\n");
    dockerfile.push_str("    ca-certificates \\\n");
    dockerfile.push_str("    libssl3 \\\n");

    // Add additional runtime dependencies
    for dep in runtime_deps {
        dockerfile.push_str(&format!("    {} \\\n", dep));
    }

    dockerfile.push_str("    && rm -rf /var/lib/apt/lists/*\n\n");

    // Copy the binary from builder
    dockerfile.push_str("# Copy the binary from builder\n");
    dockerfile.push_str(&format!(
        "COPY --from=builder /app/target/release/{} /app/\n\n",
        project_name
    ));

    // Expose port 80
    dockerfile.push_str("# Expose port 80\n");
    dockerfile.push_str("EXPOSE 80\n\n");

    // Run the binary
    dockerfile.push_str("# Run the binary\n");
    dockerfile.push_str(&format!("ENTRYPOINT [\"./{}\"]\n", project_name));

    dockerfile
}

/// Generate .dockerignore content from excludes list
fn generate_dockerignore(excludes: &[String]) -> String {
    let mut content = String::new();

    content.push_str("# Auto-generated by spruce\n");
    content.push_str("# Files and directories to exclude from Docker build context\n\n");

    // Always add system files
    content.push_str("# System files\n");
    content.push_str(".git\n");
    content.push_str(".gitignore\n");
    content.push_str(".github\n");
    content.push_str(".DS_Store\n");
    content.push_str("*.swp\n");
    content.push_str("*.swo\n");
    content.push_str("*~\n\n");

    // Add Cargo/Rust specific
    content.push_str("# Rust build artifacts\n");
    content.push_str("target/\n");
    content.push_str("Cargo.lock\n");
    content.push_str("**/*.rs.bk\n\n");

    // Add Docker files
    content.push_str("# Docker files\n");
    content.push_str("Dockerfile\n");
    content.push_str("Dockerfile.*\n");
    content.push_str("docker-compose*.yml\n");
    content.push_str("docker-compose*.yaml\n");
    content.push_str("compose*.yml\n");
    content.push_str("compose*.yaml\n");
    content.push_str(".dockerignore\n\n");

    // Add user-defined excludes
    if !excludes.is_empty() {
        content.push_str("# Project-specific excludes\n");
        for exclude in excludes {
            content.push_str(exclude);
            content.push('\n');
        }
        content.push('\n');
    }

    content
}

/// Handle .dockerignore file creation/update
fn handle_dockerignore(excludes: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let dockerignore_exists = Path::new(".dockerignore").exists();
    let dockerignore_content = generate_dockerignore(excludes);

    if dockerignore_exists {
        let overwrite = inquire::Confirm::new(
            ".dockerignore already exists. Overwrite it with spruce defaults?",
        )
        .with_default(false)
        .with_help_message("This will replace your existing .dockerignore")
        .prompt()?;

        if overwrite {
            fs::write(".dockerignore", dockerignore_content)?;
            println!("[OK] Overwrote .dockerignore");
        } else {
            println!("  Skipped .dockerignore (kept existing)");
        }
    } else {
        fs::write(".dockerignore", dockerignore_content)?;
        println!("[OK] Created .dockerignore");
    }

    Ok(())
}

struct SpruceConfig {
    namespace: String,
    project_name: String,
    version: String,
    host: Option<String>,
    domain: Option<String>,
}

fn read_spruce_config() -> Result<SpruceConfig, Box<dyn std::error::Error>> {
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let cargo_toml: toml::Value = cargo_content.parse()?;

    let spruce = cargo_toml
        .get("spruce")
        .ok_or("No [spruce] section found in Cargo.toml. Please run 'spruce init' first.")?;

    let namespace = spruce
        .get("namespace")
        .and_then(|n| n.as_str())
        .ok_or("No namespace found in [spruce] section. Please run 'spruce init' first.")?
        .to_string();

    let project_name = cargo_toml["package"]["name"]
        .as_str()
        .ok_or("Could not find package name in Cargo.toml")?
        .to_string();

    let version = cargo_toml["package"]["version"]
        .as_str()
        .ok_or("Could not find version in Cargo.toml")?
        .to_string();

    let host = spruce
        .get("host")
        .and_then(|h| h.as_str())
        .map(String::from);

    let domain = spruce
        .get("domain")
        .and_then(|d| d.as_str())
        .map(String::from);

    Ok(SpruceConfig {
        namespace,
        project_name,
        version,
        host,
        domain,
    })
}

fn ssh_exec(sh: &Shell, host: &str, command: &str) -> Result<(), Box<dyn std::error::Error>> {
    cmd!(sh, "ssh {host} ONCE_REDUCED_MOTION=true {command}").run()?;
    Ok(())
}

fn deploy(host_override: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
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
    ssh_exec(&sh, &host, &format!("once update {app_host} --image {full_image}"))?;
    println!("[OK] Updated {} on {}", full_image, host);

    Ok(())
}

fn remote(command: &RemoteCommands) -> Result<(), Box<dyn std::error::Error>> {
    let sh = Shell::new()?;
    let config = read_spruce_config()?;
    let host = config.host.ok_or(
        "No VPS host configured. Add 'host = \"user@hostname\"' to [spruce] section in Cargo.toml",
    )?;

    match command {
        RemoteCommands::Ls => {
            ssh_exec(&sh, &host, "once list")?;
        }
        RemoteCommands::Start { app_host } => {
            println!("Starting {} on {}...", app_host, host);
            ssh_exec(&sh, &host, &format!("once start {app_host}"))?;
        }
        RemoteCommands::Stop { app_host } => {
            println!("Stopping {} on {}...", app_host, host);
            ssh_exec(&sh, &host, &format!("once stop {app_host}"))?;
        }
        RemoteCommands::Remove {
            app_host,
            remove_data,
        } => {
            let data_flag = if *remove_data { " --remove-data" } else { "" };
            println!("Removing {} on {}...", app_host, host);
            ssh_exec(&sh, &host, &format!("once remove {app_host}{data_flag}"))?;
        }
        RemoteCommands::Update { app_host, image } => {
            if let Some(img) = image {
                println!("Updating {} (image: {}) on {}...", app_host, img, host);
                ssh_exec(
                    &sh,
                    &host,
                    &format!("once update {app_host} --image {img}"),
                )?;
            } else {
                println!("Updating {} on {}...", app_host, host);
                ssh_exec(&sh, &host, &format!("once update {app_host}"))?;
            }
        }
        RemoteCommands::Backup {
            app_host,
            filename,
        } => {
            println!("Backing up {} on {}...", app_host, host);
            ssh_exec(
                &sh,
                &host,
                &format!("once backup {app_host} {filename}"),
            )?;
        }
    }

    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { namespace } => init(namespace),
        Commands::Build => build(),
        Commands::Push => push(),
        Commands::Mode { mode } => set_mode(&mode),
        Commands::Release => release(),
        Commands::Deploy { host } => deploy(host),
        Commands::Remote { command } => remote(&command),
    }
}

/// Files/directories to always ignore (system files, Docker files)
const ALWAYS_IGNORED: &[&str] = &[
    ".git",
    ".gitignore",
    ".github",
    ".gitlab-ci.yml",
    ".travis.yml",
    ".circleci",
    "target",
    "Dockerfile",
    "dockerfile",
    "Dockerfile.",
    "docker-compose.yml",
    "docker-compose.yaml",
    "compose.yml",
    "compose.yaml",
    ".dockerignore",
];

/// Read .dockerignore file and return list of patterns
fn read_dockerignore_patterns() -> Vec<String> {
    let mut patterns = Vec::new();

    if let Ok(content) = fs::read_to_string(".dockerignore") {
        for line in content.lines() {
            let line = line.trim();
            // Skip empty lines and comments
            if !line.is_empty() && !line.starts_with('#') {
                patterns.push(line.to_string());
            }
        }
    }

    patterns
}

/// Check if a filename matches a .dockerignore pattern
/// Supports basic glob patterns like *.log, target/, etc.
fn matches_dockerignore_pattern(name: &str, pattern: &str) -> bool {
    let pattern = pattern.trim();

    // Handle directory patterns (ending with /)
    if pattern.ends_with('/') {
        let dir_pattern = &pattern[..pattern.len() - 1];
        return name == dir_pattern;
    }

    // Handle wildcard patterns like *.log
    if pattern.starts_with("*.") {
        let ext = &pattern[1..]; // e.g., .log
        return name.ends_with(ext);
    }

    // Handle patterns with * in the middle or end
    if pattern.contains('*') {
        // Convert glob pattern to a simple check
        // This is a basic implementation - handles patterns like "Dockerfile.*"
        if pattern.starts_with("*") {
            let suffix = &pattern[1..];
            return name.ends_with(suffix);
        }
        if pattern.ends_with("*") {
            let prefix = &pattern[..pattern.len() - 1];
            return name.starts_with(prefix);
        }
        // For patterns like "Dockerfile.*", check if name starts with the prefix
        if let Some(pos) = pattern.find("*") {
            let prefix = &pattern[..pos];
            let suffix = &pattern[pos + 1..];
            return name.starts_with(prefix) && name.ends_with(suffix);
        }
    }

    // Exact match
    name == pattern
}

/// Check if a file should be excluded based on .dockerignore patterns
fn should_exclude_by_dockerignore(name: &str) -> bool {
    let patterns = read_dockerignore_patterns();

    for pattern in patterns {
        if matches_dockerignore_pattern(name, &pattern) {
            return true;
        }
    }

    false
}

/// Discover files and directories in the current directory
/// Returns a tuple of (potential_includes, potential_excludes)
fn discover_files() -> (Vec<String>, Vec<String>) {
    let mut includes = Vec::new();
    let mut excludes = Vec::new();

    if let Ok(entries) = fs::read_dir(".") {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();

            // Skip hidden files (these go to excludes by default)
            if name.starts_with('.') {
                excludes.push(name);
                continue;
            }

            // Skip files/directories that are always ignored
            if ALWAYS_IGNORED.iter().any(|&ignored| {
                name == ignored
                    || name.starts_with("Dockerfile.")
                    || name.starts_with("dockerfile.")
            }) {
                excludes.push(name);
                continue;
            }

            // Skip files that match .dockerignore patterns
            if should_exclude_by_dockerignore(&name) {
                excludes.push(name);
                continue;
            }

            includes.push(name);
        }
    }

    includes.sort();
    excludes.sort();
    (includes, excludes)
}

/// Ask user for additional tools to install in the Dockerfile
/// Returns the list of tools (e.g., ["curl", "jq"]) and whether any new tools were added
fn ask_for_tools(
    existing_tools: &[String],
) -> Result<(Vec<String>, bool), Box<dyn std::error::Error>> {
    let mut selected = existing_tools.to_vec();
    let mut new_tools_added = false;

    println!("\nAdditional tools installation:");
    println!(
        "   (Already configured: {})",
        if existing_tools.is_empty() {
            "none".to_string()
        } else {
            existing_tools.join(", ")
        }
    );

    // Ask if user wants to add tools
    let should_add_tools =
        inquire::Confirm::new("Do you want to add additional tools to install in the Dockerfile?")
            .with_default(false)
            .with_help_message(
                "These are apt packages that will be installed during the build stage",
            )
            .prompt()?;

    if should_add_tools {
        loop {
            let tool: String = Text::new("Enter tool name (or press Enter to finish):")
                .with_help_message("Example: curl, jq, vim, git")
                .prompt()?;

            let tool = tool.trim();
            if tool.is_empty() {
                break;
            }

            if !selected.contains(&tool.to_string()) {
                selected.push(tool.to_string());
                new_tools_added = true;
                println!("  [OK] Added '{}' to additional tools", tool);
            } else {
                println!("  '{}' is already in the list", tool);
            }

            // Ask if they want to add more
            let add_more = inquire::Confirm::new("Add another tool?")
                .with_default(true)
                .prompt()?;

            if !add_more {
                break;
            }
        }
    }

    Ok((selected, new_tools_added))
}

/// Ask user for additional runtime dependencies to install in the Dockerfile
/// Returns the list of runtime deps and whether any new ones were added
fn ask_for_runtime_deps(
    existing_deps: &[String],
) -> Result<(Vec<String>, bool), Box<dyn std::error::Error>> {
    let mut selected = existing_deps.to_vec();
    let mut new_deps_added = false;

    println!("\nAdditional runtime dependencies:");
    println!(
        "   (Already configured: {})",
        if existing_deps.is_empty() {
            "none".to_string()
        } else {
            existing_deps.join(", ")
        }
    );

    // Ask if user wants to add runtime deps
    let should_add_deps = inquire::Confirm::new(
        "Do you want to add additional runtime dependencies?",
    )
    .with_default(false)
    .with_help_message(
        "These are apt packages that will be installed in the runtime stage (not build stage)",
    )
    .prompt()?;

    if should_add_deps {
        loop {
            let dep: String = Text::new("Enter runtime dependency (or press Enter to finish):")
                .with_help_message("Example: postgresql-client, redis-tools")
                .prompt()?;

            let dep = dep.trim();
            if dep.is_empty() {
                break;
            }

            if !selected.contains(&dep.to_string()) {
                selected.push(dep.to_string());
                new_deps_added = true;
                println!("  [OK] Added '{}' to runtime dependencies", dep);
            } else {
                println!("  '{}' is already in the list", dep);
            }

            // Ask if they want to add more
            let add_more = inquire::Confirm::new("Add another runtime dependency?")
                .with_default(true)
                .prompt()?;

            if !add_more {
                break;
            }
        }
    }

    Ok((selected, new_deps_added))
}

/// Ask user which files to include, one by one
/// Returns (includes, excludes) - files not included go to excludes
fn ask_for_files(
    existing_includes: &[String],
    existing_excludes: &[String],
) -> Result<(Vec<String>, Vec<String>), Box<dyn std::error::Error>> {
    let (available_includes, _) = discover_files();
    let mut selected = existing_includes.to_vec();
    let mut excludes = existing_excludes.to_vec();

    // Filter out files that are already in includes or excludes
    let new_files: Vec<String> = available_includes
        .into_iter()
        .filter(|f| !existing_includes.contains(f) && !existing_excludes.contains(f))
        .collect();

    if new_files.is_empty() {
        println!("  No new files to add.");
        return Ok((selected, excludes));
    }

    println!("\nSelect files/directories to include in the Docker build:");
    println!("   (Files you skip will be excluded from the Docker build context)");
    println!(
        "   (Already included: {})",
        if existing_includes.is_empty() {
            "none".to_string()
        } else {
            existing_includes.join(", ")
        }
    );
    println!();

    for file in new_files {
        let should_include = inquire::Confirm::new(&format!("Include '{}'?", file))
            .with_default(false)
            .prompt()?;

        if should_include {
            selected.push(file);
        } else {
            excludes.push(file);
        }
    }

    // Allow adding custom exclude patterns
    let add_custom = inquire::Confirm::new("Add custom exclude patterns?")
        .with_default(false)
        .with_help_message("Add patterns like '*.log', 'tests/', etc.")
        .prompt()?;

    if add_custom {
        loop {
            let pattern: String = Text::new("Enter exclude pattern (or press Enter to finish):")
                .with_help_message("Examples: *.log, tests/, *.tmp, docs/")
                .prompt()?;

            let pattern = pattern.trim();
            if pattern.is_empty() {
                break;
            }

            if !excludes.contains(&pattern.to_string()) {
                excludes.push(pattern.to_string());
                println!("  [OK] Added '{}' to excludes", pattern);
            } else {
                println!("  '{}' is already in the list", pattern);
            }

            let add_more = inquire::Confirm::new("Add another exclude pattern?")
                .with_default(true)
                .prompt()?;

            if !add_more {
                break;
            }
        }
    }

    excludes.sort();
    excludes.dedup();
    Ok((selected, excludes))
}

fn init(namespace: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    // Check if Cargo.toml exists
    if !Path::new("Cargo.toml").exists() {
        eprintln!(
            "Error: No Cargo.toml found in current directory. Please run this in a Rust project."
        );
        std::process::exit(1);
    }

    // Read Cargo.toml to check for existing namespace
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let mut cargo_toml: toml::Value = cargo_content.parse()?;

    // Get namespace from argument, existing Cargo.toml, or prompt
    let namespace = match namespace {
        Some(ns) => ns,
        None => {
            // Check if namespace already exists in [spruce] section
            let existing_namespace = cargo_toml
                .get("spruce")
                .and_then(|s| s.get("namespace"))
                .and_then(|n| n.as_str())
                .map(String::from);

            match existing_namespace {
                Some(ns) => {
                    println!("Using existing namespace from Cargo.toml: '{}'", ns);
                    ns
                }
                None => Text::new("Enter the Docker namespace (e.g., your-dockerhub-username):")
                    .with_help_message("This will be used as the registry namespace")
                    .prompt()?
                    .trim()
                    .to_string(),
            }
        }
    };

    if namespace.is_empty() {
        eprintln!("Error: Namespace cannot be empty");
        std::process::exit(1);
    }

    let project_name: String = cargo_toml["package"]["name"]
        .as_str()
        .ok_or("Could not find package name in Cargo.toml")?
        .to_string();

    // Check if [spruce] section already exists and get existing includes and tools
    let existing_includes: Vec<String> = cargo_toml
        .get("spruce")
        .and_then(|s| s.get("includes"))
        .and_then(|i| i.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let existing_tools: Vec<String> = cargo_toml
        .get("spruce")
        .and_then(|s| s.get("additional_tools"))
        .and_then(|t| t.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let existing_runtime_deps: Vec<String> = cargo_toml
        .get("spruce")
        .and_then(|s| s.get("runtime_deps"))
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    let existing_excludes: Vec<String> = cargo_toml
        .get("spruce")
        .and_then(|s| s.get("excludes"))
        .and_then(|e| e.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default();

    // Ask for files to include/exclude (files not included go to excludes)
    let (includes, excludes) = ask_for_files(&existing_includes, &existing_excludes)?;

    // Ask for additional tools to install
    let (additional_tools, _new_tools_added) = ask_for_tools(&existing_tools)?;

    // Ask for additional runtime dependencies
    let (runtime_deps, _new_runtime_deps_added) = ask_for_runtime_deps(&existing_runtime_deps)?;

    // Ask for VPS host
    let vps_host: String = Text::new("Enter VPS host (e.g., user@myvps, leave empty to skip):")
        .with_help_message("This is used by 'spruce deploy' and 'spruce remote' to SSH into your VPS")
        .with_default("")
        .prompt()?
        .trim()
        .to_string();

    // Ask for domain
    let domain: String = Text::new("Enter domain (e.g., silenlocatelli.ch, leave empty to skip):")
        .with_help_message("Used by 'spruce deploy' to construct the app hostname as <name>.<domain>")
        .with_default("")
        .prompt()?
        .trim()
        .to_string();

    // Add or update [spruce] section with namespace, mode, host, includes, and additional_tools
    let mut spruce_table = toml::map::Map::new();
    spruce_table.insert(
        "namespace".to_string(),
        toml::Value::String(namespace.clone()),
    );
    spruce_table.insert("mode".to_string(), toml::Value::String("alpha".to_string()));

    if !vps_host.is_empty() {
        spruce_table.insert("host".to_string(), toml::Value::String(vps_host.clone()));
    }

    if !domain.is_empty() {
        spruce_table.insert("domain".to_string(), toml::Value::String(domain.clone()));
    }

    // Store includes as an array
    let includes_array: Vec<toml::Value> = includes
        .iter()
        .map(|s| toml::Value::String(s.clone()))
        .collect();
    spruce_table.insert("includes".to_string(), toml::Value::Array(includes_array));

    // Store additional_tools as an array
    let tools_array: Vec<toml::Value> = additional_tools
        .iter()
        .map(|s| toml::Value::String(s.clone()))
        .collect();
    spruce_table.insert(
        "additional_tools".to_string(),
        toml::Value::Array(tools_array),
    );

    // Store runtime_deps as an array
    let runtime_deps_array: Vec<toml::Value> = runtime_deps
        .iter()
        .map(|s| toml::Value::String(s.clone()))
        .collect();
    spruce_table.insert(
        "runtime_deps".to_string(),
        toml::Value::Array(runtime_deps_array),
    );

    // Store excludes as an array
    let excludes_array: Vec<toml::Value> = excludes
        .iter()
        .map(|s| toml::Value::String(s.clone()))
        .collect();
    spruce_table.insert("excludes".to_string(), toml::Value::Array(excludes_array));

    if let toml::Value::Table(ref mut table) = cargo_toml {
        table.insert("spruce".to_string(), toml::Value::Table(spruce_table));
    }

    let updated_cargo = toml::to_string_pretty(&cargo_toml)?;
    fs::write("Cargo.toml", updated_cargo)?;
    println!("[OK] Added [spruce] section to Cargo.toml");
    println!("  namespace = '{}'", namespace);
    println!("  mode = 'alpha'");
    if !vps_host.is_empty() {
        println!("  host = '{}'", vps_host);
    }
    if !domain.is_empty() {
        println!("  domain = '{}'", domain);
    }
    if !includes.is_empty() {
        println!(
            "  includes = [{}]",
            includes
                .iter()
                .map(|s| format!("'{}'", s))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !additional_tools.is_empty() {
        println!(
            "  additional_tools = [{}]",
            additional_tools
                .iter()
                .map(|s| format!("'{}'", s))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !excludes.is_empty() {
        println!(
            "  excludes = [{}]",
            excludes
                .iter()
                .map(|s| format!("'{}'", s))
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    // Handle Dockerfile
    let dockerfile_exists = Path::new("Dockerfile").exists();

    if dockerfile_exists {
        // Ask user if they want to overwrite
        let overwrite = inquire::Confirm::new("Dockerfile already exists. Overwrite it?")
            .with_default(false)
            .prompt()?;

        if overwrite {
            let dockerfile_content =
                generate_dockerfile(&project_name, &includes, &additional_tools, &runtime_deps);
            fs::write("Dockerfile", dockerfile_content)?;
            println!("[OK] Overwrote Dockerfile");
        } else {
            println!("  Skipped Dockerfile (kept existing)");
        }
    } else {
        // Generate new Dockerfile from template
        let dockerfile_content =
            generate_dockerfile(&project_name, &includes, &additional_tools, &runtime_deps);
        fs::write("Dockerfile", dockerfile_content)?;
        println!("[OK] Created Dockerfile");
    }

    // Handle .dockerignore
    handle_dockerignore(&excludes)?;

    println!("\nInitialization complete!");
    println!("   Image name: {}/{}\n", namespace, project_name);
    println!("The [spruce] section in Cargo.toml now contains:");
    println!(
        "   namespace = \"{}\"  # Docker registry namespace",
        namespace
    );
    println!("   mode = \"alpha\"       # version bump mode (alpha/beta/normal)");
    if !includes.is_empty() {
        println!(
            "   includes = {:?}  # files to include in Docker build",
            includes
        );
    }
    if !additional_tools.is_empty() {
        println!(
            "   additional_tools = {:?}  # tools to install in Dockerfile",
            additional_tools
        );
    }
    if !excludes.is_empty() {
        println!(
            "   excludes = {:?}  # files excluded from Docker build context",
            excludes
        );
    }
    println!("\nNext steps:");
    println!("   - Run 'spruce build' to build the image");
    println!("   - Run 'spruce push' to push to the registry");
    println!("   - Run 'spruce deploy' to deploy on your VPS");
    println!("   - Run 'spruce remote ls' to list apps on your VPS");
    println!("   - Run 'spruce mode <alpha|beta|normal>' to change mode");
    println!("   - Run 'spruce init' again to add more files or tools");

    Ok(())
}

fn build() -> Result<(), Box<dyn std::error::Error>> {
    let sh = Shell::new()?;

    // Read Cargo.toml
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let mut cargo_toml: toml::Value = cargo_content.parse()?;

    // Check if [spruce] section exists and extract values
    let (namespace, mode, project_name): (String, String, String) = {
        let spruce = cargo_toml
            .get("spruce")
            .ok_or("No [spruce] section found in Cargo.toml. Please run 'spruce init' first.")?;

        let ns = spruce
            .get("namespace")
            .and_then(|n| n.as_str())
            .ok_or("No namespace found in [spruce] section. Please run 'spruce init' first.")?
            .to_string();

        let md = spruce
            .get("mode")
            .and_then(|m| m.as_str())
            .unwrap_or("alpha")
            .to_string();

        let pn = cargo_toml["package"]["name"]
            .as_str()
            .ok_or("Could not find package name in Cargo.toml")?
            .to_string();

        (ns, md, pn)
    };

    // Check if Dockerfile exists
    if !Path::new("Dockerfile").exists() {
        eprintln!("Error: Dockerfile not found. Please run 'spruce init' first.");
        std::process::exit(1);
    }

    let current_version = cargo_toml["package"]["version"]
        .as_str()
        .ok_or("Could not find version in Cargo.toml")?
        .to_string();

    let new_version = bump_version(&current_version, &mode)?;

    // Update version in Cargo.toml
    cargo_toml["package"]["version"] = toml::Value::String(new_version.clone());
    let updated_cargo = toml::to_string_pretty(&cargo_toml)?;
    fs::write("Cargo.toml", updated_cargo)?;
    println!(
        "[OK] Updated Cargo.toml version: {} -> {}",
        current_version, new_version
    );
    println!("  (using '{}' mode)", mode);

    // Build Docker image
    let full_image_name = format!("{}/{}:{}", namespace, project_name, new_version);
    let latest_image_name = format!("{}/{}:latest", namespace, project_name);

    println!("\nBuilding Docker image: {}", full_image_name);

    cmd!(
        sh,
        "docker build -t {full_image_name} -t {latest_image_name} ."
    )
    .run()?;

    println!("[OK] Successfully built image: {}", full_image_name);
    println!("[OK] Tagged as: {}", latest_image_name);

    Ok(())
}

fn push() -> Result<(), Box<dyn std::error::Error>> {
    let sh = Shell::new()?;

    // Read Cargo.toml
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let cargo_toml: toml::Value = cargo_content.parse()?;

    // Check if [spruce] section exists
    let spruce = cargo_toml
        .get("spruce")
        .ok_or("No [spruce] section found in Cargo.toml. Please run 'spruce init' first.")?;

    let namespace = spruce
        .get("namespace")
        .and_then(|n| n.as_str())
        .ok_or("No namespace found in [spruce] section. Please run 'spruce init' first.")?;

    let project_name = cargo_toml["package"]["name"]
        .as_str()
        .ok_or("Could not find package name in Cargo.toml")?;

    let version = cargo_toml["package"]["version"]
        .as_str()
        .ok_or("Could not find version in Cargo.toml")?;

    let full_image_name = format!("{}/{}:{}", namespace, project_name, version);
    let latest_image_name = format!("{}/{}:latest", namespace, project_name);

    println!("Pushing image: {}", full_image_name);

    cmd!(sh, "docker push {full_image_name}").run()?;
    println!("[OK] Pushed {}", full_image_name);

    cmd!(sh, "docker push {latest_image_name}").run()?;
    println!("[OK] Pushed {}", latest_image_name);

    println!("\nPush complete!");

    Ok(())
}

fn set_mode(mode: &str) -> Result<(), Box<dyn std::error::Error>> {
    // Validate mode
    match mode {
        "alpha" | "beta" | "normal" => {}
        _ => {
            eprintln!(
                "Error: Invalid mode '{}'. Use 'alpha', 'beta', or 'normal'",
                mode
            );
            std::process::exit(1);
        }
    }

    // Check if Cargo.toml exists
    if !Path::new("Cargo.toml").exists() {
        eprintln!("Error: No Cargo.toml found in current directory.");
        std::process::exit(1);
    }

    // Read and update Cargo.toml
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let mut cargo_toml: toml::Value = cargo_content.parse()?;

    // Add or update [spruce] section with the new mode
    if let Some(spruce) = cargo_toml.get_mut("spruce") {
        if let toml::Value::Table(table) = spruce {
            table.insert("mode".to_string(), toml::Value::String(mode.to_string()));
        }
    } else {
        eprintln!("Error: No [spruce] section found. Please run 'spruce init' first.");
        std::process::exit(1);
    }

    let updated_cargo = toml::to_string_pretty(&cargo_toml)?;
    fs::write("Cargo.toml", updated_cargo)?;

    println!("[OK] Set mode to '{}' in Cargo.toml [spruce] section", mode);
    match mode {
        "alpha" => println!("  Next build will bump patch version (e.g., 0.1.0 -> 0.1.1)"),
        "beta" => println!("  Next build will bump minor version (e.g., 0.1.3 -> 0.2.0)"),
        "normal" => println!("  Next build will bump patch version (e.g., 0.1.0 -> 0.1.1)"),
        _ => {}
    }

    Ok(())
}

fn release() -> Result<(), Box<dyn std::error::Error>> {
    let sh = Shell::new()?;

    // Step 1: Build the Docker image
    println!("\nStep 1/4: Building Docker image...");
    build()?;

    // Step 2: Commit changes with "chore: update version"
    println!("\nStep 2/4: Committing version update...");
    cmd!(sh, "git add -A").run()?;
    cmd!(sh, "git commit -m 'chore: update version'").run()?;
    println!("[OK] Committed with message: chore: update version");

    // Step 3: Push to git remote
    println!("\nStep 3/4: Pushing to git remote...");
    cmd!(sh, "git push").run()?;
    println!("[OK] Pushed to git remote");

    // Step 4: Push Docker image
    println!("\nStep 4/4: Pushing Docker image...");
    push()?;

    println!("\nRelease complete!");

    Ok(())
}

fn bump_version(version: &str, mode: &str) -> Result<String, Box<dyn std::error::Error>> {
    let parts: Vec<&str> = version.split('.').collect();

    if parts.len() != 3 {
        return Err(format!(
            "Invalid version format: {}. Expected semver format (x.y.z)",
            version
        )
        .into());
    }

    let major: u64 = parts[0].parse()?;
    let minor: u64 = parts[1].parse()?;
    let patch: u64 = parts[2].parse()?;

    let new_version = match mode {
        "alpha" => {
            // Alpha: increment patch (last number)
            format!("{}.{}.{}", major, minor, patch + 1)
        }
        "beta" => {
            // Beta: increment minor (middle number), reset patch
            format!("{}.{}.{}", major, minor + 1, 0)
        }
        "normal" => {
            // Normal: increment patch (last number)
            format!("{}.{}.{}", major, minor, patch + 1)
        }
        _ => {
            return Err(format!("Invalid mode: {}. Use 'alpha', 'beta', or 'normal'", mode).into());
        }
    };

    Ok(new_version)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_bump_version_alpha() {
        assert_eq!(bump_version("1.2.3", "alpha").unwrap(), "1.2.4");
        assert_eq!(bump_version("0.0.0", "alpha").unwrap(), "0.0.1");
        assert_eq!(bump_version("10.20.99", "alpha").unwrap(), "10.20.100");
    }

    #[test]
    fn test_bump_version_beta() {
        assert_eq!(bump_version("1.2.3", "beta").unwrap(), "1.3.0");
        assert_eq!(bump_version("0.0.5", "beta").unwrap(), "0.1.0");
        assert_eq!(bump_version("2.9.99", "beta").unwrap(), "2.10.0");
    }

    #[test]
    fn test_bump_version_normal() {
        assert_eq!(bump_version("1.2.3", "normal").unwrap(), "1.2.4");
        assert_eq!(bump_version("0.0.0", "normal").unwrap(), "0.0.1");
        assert_eq!(bump_version("5.10.0", "normal").unwrap(), "5.10.1");
    }

    #[test]
    fn test_bump_version_invalid_format() {
        assert!(bump_version("1.2", "alpha").is_err());
        assert!(bump_version("1.2.3.4", "alpha").is_err());
        assert!(bump_version("not-a-version", "alpha").is_err());
    }

    #[test]
    fn test_bump_version_invalid_mode() {
        assert!(bump_version("1.2.3", "invalid").is_err());
        assert!(bump_version("1.2.3", "").is_err());
    }

    #[test]
    fn test_generate_dockerfile_without_additional_tools() {
        let dockerfile = generate_dockerfile("myapp", &["src".to_string()], &[], &[]);

        // Check that default dependencies are present
        assert!(dockerfile.contains("pkg-config"));
        assert!(dockerfile.contains("libssl-dev"));

        // Check that no additional tools are present
        assert!(!dockerfile.contains("curl"));
        assert!(!dockerfile.contains("jq"));

        // Check cargo-chef caching structure
        assert!(dockerfile.contains("cargo-chef"));
        assert!(dockerfile.contains("cargo chef prepare"));
        assert!(dockerfile.contains("cargo chef cook"));
        assert!(dockerfile.contains("recipe.json"));

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS base-builder"));
        assert!(dockerfile.contains("FROM base-builder AS builder"));
        assert!(dockerfile.contains("FROM debian:bookworm-slim"));
        assert!(dockerfile.contains("COPY --from=builder /app/target/release/myapp"));
    }

    #[test]
    fn test_generate_dockerfile_with_additional_tools() {
        let tools = vec!["curl".to_string(), "jq".to_string(), "git".to_string()];
        let dockerfile = generate_dockerfile("myapp", &["src".to_string()], &tools, &[]);

        // Check that default dependencies are present
        assert!(dockerfile.contains("pkg-config"));
        assert!(dockerfile.contains("libssl-dev"));

        // Check that additional tools are present in the build stage
        assert!(dockerfile.contains("curl"));
        assert!(dockerfile.contains("jq"));
        assert!(dockerfile.contains("git"));

        // Check cargo-chef caching structure
        assert!(dockerfile.contains("cargo-chef"));
        assert!(dockerfile.contains("cargo chef prepare"));
        assert!(dockerfile.contains("cargo chef cook"));

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS base-builder"));
        assert!(dockerfile.contains("FROM base-builder AS builder"));
        assert!(dockerfile.contains("FROM debian:bookworm-slim"));
    }

    #[test]
    fn test_generate_dockerfile_with_runtime_deps() {
        let runtime_deps = vec!["postgresql-client".to_string(), "redis-tools".to_string()];
        let dockerfile = generate_dockerfile("myapp", &["src".to_string()], &[], &runtime_deps);

        // Check that default runtime dependencies are present
        assert!(dockerfile.contains("ca-certificates"));
        assert!(dockerfile.contains("libssl3"));

        // Check that additional runtime deps are present in the runtime stage
        assert!(dockerfile.contains("postgresql-client"));
        assert!(dockerfile.contains("redis-tools"));

        // Check cargo-chef caching structure
        assert!(dockerfile.contains("cargo-chef"));
        assert!(dockerfile.contains("cargo chef prepare"));
        assert!(dockerfile.contains("cargo chef cook"));

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS base-builder"));
        assert!(dockerfile.contains("FROM base-builder AS builder"));
        assert!(dockerfile.contains("FROM debian:bookworm-slim"));
    }

    #[test]
    fn test_generate_dockerignore_default() {
        let dockerignore = generate_dockerignore(&[]);

        // Check that system files are excluded
        assert!(dockerignore.contains(".git"));
        assert!(dockerignore.contains(".gitignore"));
        assert!(dockerignore.contains(".github"));
        assert!(dockerignore.contains(".DS_Store"));

        // Check that Rust build artifacts are excluded
        assert!(dockerignore.contains("target/"));
        assert!(dockerignore.contains("Cargo.lock"));
        assert!(dockerignore.contains("**/*.rs.bk"));

        // Check that Docker files are excluded
        assert!(dockerignore.contains("Dockerfile"));
        assert!(dockerignore.contains("Dockerfile.*"));
        assert!(dockerignore.contains("docker-compose*.yml"));
        assert!(dockerignore.contains(".dockerignore"));

        // Should have the header
        assert!(dockerignore.contains("# Auto-generated by spruce"));
    }

    #[test]
    fn test_generate_dockerignore_with_excludes() {
        let excludes = vec!["tests".to_string(), "*.log".to_string(), "docs".to_string()];
        let dockerignore = generate_dockerignore(&excludes);

        // Check default exclusions are still there
        assert!(dockerignore.contains(".git"));
        assert!(dockerignore.contains("target/"));

        // Check custom excludes are present
        assert!(dockerignore.contains("tests"));
        assert!(dockerignore.contains("*.log"));
        assert!(dockerignore.contains("docs"));

        // Check the section header
        assert!(dockerignore.contains("# Project-specific excludes"));
    }

    #[test]
    fn test_generate_dockerignore_format() {
        let excludes = vec!["node_modules".to_string()];
        let dockerignore = generate_dockerignore(&excludes);

        // Each exclude should be on its own line
        let lines: Vec<&str> = dockerignore.lines().collect();
        assert!(lines.iter().any(|&line| line == "node_modules"));
        assert!(lines.iter().any(|&line| line == ".git"));
        assert!(lines.iter().any(|&line| line == "target/"));
    }
}

#[cfg(test)]
mod toml_tests {
    // Tests for various Cargo.toml parsing scenarios

    #[test]
    fn test_parse_simple_cargo_toml() {
        let cargo_toml = r#"
[package]
name = "test"
version = "0.1.0"
edition = "2021"

[dependencies]
serde = "1.0"
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse simple TOML");
        assert_eq!(parsed["package"]["name"].as_str(), Some("test"));

        // Test roundtrip
        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        let reparsed: toml::Value = serialized.parse().expect("Should reparse serialized");
        assert_eq!(reparsed["package"]["name"].as_str(), Some("test"));
    }

    #[test]
    fn test_parse_cargo_toml_with_dependencies_first() {
        // This is the format spruce generates
        let cargo_toml = r#"[dependencies]
serde = "1.0"
toml = "1"

[package]
name = "spruce"
version = "0.1.0"
edition = "2024"
"#;

        let parsed: toml::Value = cargo_toml
            .parse()
            .expect("Should parse TOML with deps first");
        assert_eq!(parsed["package"]["name"].as_str(), Some("spruce"));

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Serialized:\n{}", serialized);
        let reparsed: toml::Value = serialized.parse().expect("Should reparse serialized");
        assert_eq!(reparsed["package"]["name"].as_str(), Some("spruce"));
    }

    #[test]
    fn test_parse_cargo_toml_with_spruce_section() {
        let cargo_toml = r#"[dependencies]
actix-web = "4"

[package]
name = "fig"
version = "0.1.3"
edition = "2024"

[spruce]
mode = "alpha"
namespace = "silenloc"
"#;

        let parsed: toml::Value = cargo_toml
            .parse()
            .expect("Should parse TOML with spruce section");

        let spruce = parsed.get("spruce").expect("Should have spruce section");
        assert_eq!(spruce["mode"].as_str(), Some("alpha"));
        assert_eq!(spruce["namespace"].as_str(), Some("silenloc"));

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Serialized with spruce:\n{}", serialized);
    }

    #[test]
    fn test_parse_cargo_toml_with_table_dependencies() {
        let cargo_toml = r#"[dependencies]
serde = { version = "1.0", features = ["derive"] }
tokio = { version = "1", features = ["full"] }

[package]
name = "test"
version = "0.1.0"
edition = "2024"
"#;

        let parsed: toml::Value = cargo_toml
            .parse()
            .expect("Should parse TOML with table deps");

        let serde_dep = &parsed["dependencies"]["serde"];
        assert_eq!(serde_dep["version"].as_str(), Some("1.0"));

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Serialized with table deps:\n{}", serialized);
    }

    #[test]
    fn test_parse_spruce_project_cargo_toml() {
        // This is the exact format of spruce's own Cargo.toml
        let cargo_toml = r#"[dependencies]
inquire = "0.9"
toml = "1"
xshell = "0.2"

[dependencies.clap]
features = ["derive"]
version = "4"

[dependencies.serde]
features = ["derive"]
version = "1.0"

[package]
edition = "2024"
name = "spruce"
version = "0.1.0"
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse spruce TOML");
        assert_eq!(parsed["package"]["name"].as_str(), Some("spruce"));
        assert_eq!(parsed["package"]["version"].as_str(), Some("0.1.0"));

        // Check dependencies
        let deps = parsed["dependencies"]
            .as_table()
            .expect("Should have deps table");
        assert!(deps.contains_key("inquire"));
        assert!(deps.contains_key("clap"));

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Serialized spruce Cargo.toml:\n{}", serialized);

        // Verify it can be reparsed
        let reparsed: toml::Value = serialized.parse().expect("Should reparse serialized");
        assert_eq!(reparsed["package"]["name"].as_str(), Some("spruce"));
    }

    #[test]
    fn test_parse_fig_project_cargo_toml() {
        // This is the exact format of fig's Cargo.toml
        let cargo_toml = r#"[dependencies]
actix-multipart = "0.7"
actix-web = "4"
argon2 = "0.5"
base64 = "0.22"
chrono = "0.4"
env_logger = "0.11"
git2 = "0.18"
hex = "0.4"
libsql = "0.9"
log = "0.4"
pulldown-cmark = "0.12"
rand = "0.8"
xshell = "0.2.7"

[dependencies.maud]
features = ["actix-web"]
version = "0.27.0"

[dependencies.reqwest]
default-features = false
features = ["rustls-tls"]
version = "0.12"

[dependencies.serde]
features = ["derive"]
version = "1.0"

[dependencies.tokio]
features = ["full"]
version = "1"

[dependencies.uuid]
features = ["v4"]
version = "1.23.0"

[dev-dependencies.tokio]
features = ["full"]
version = "1"

[package]
edition = "2024"
name = "fig"
version = "0.1.3"

[spruce]
mode = "alpha"
namespace = "silenloc"
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse fig TOML");
        assert_eq!(parsed["package"]["name"].as_str(), Some("fig"));

        let spruce = parsed.get("spruce").expect("Should have spruce section");
        assert_eq!(spruce["mode"].as_str(), Some("alpha"));

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Serialized fig Cargo.toml:\n{}", serialized);

        let reparsed: toml::Value = serialized.parse().expect("Should reparse serialized");
        assert_eq!(reparsed["package"]["name"].as_str(), Some("fig"));
    }

    #[test]
    fn test_update_version_in_cargo_toml() {
        let cargo_toml = r#"[dependencies]
serde = "1.0"

[package]
name = "test"
version = "0.1.0"
edition = "2024"

[spruce]
mode = "alpha"
namespace = "test"
"#;

        let mut parsed: toml::Value = cargo_toml.parse().expect("Should parse");

        // Update version (like spruce does)
        parsed["package"]["version"] = toml::Value::String("0.1.1".to_string());

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Updated Cargo.toml:\n{}", serialized);

        assert!(serialized.contains("version = \"0.1.1\""));

        // Verify it can be reparsed
        let reparsed: toml::Value = serialized.parse().expect("Should reparse");
        assert_eq!(reparsed["package"]["version"].as_str(), Some("0.1.1"));
    }

    #[test]
    fn test_cargo_toml_without_spruce_section() {
        // This is what happens when running spruce build without init
        let cargo_toml = r#"[package]
name = "test"
version = "0.1.0"
edition = "2024"

[dependencies]
serde = "1.0"
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse");

        // spruce section should not exist
        assert!(parsed.get("spruce").is_none());

        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        println!("Without spruce section:\n{}", serialized);
    }

    #[test]
    fn test_parse_cargo_toml_with_additional_tools() {
        let cargo_toml = r#"[dependencies]
serde = "1.0"

[package]
name = "test"
version = "0.1.0"
edition = "2024"

[spruce]
mode = "alpha"
namespace = "test"
additional_tools = ["curl", "jq", "vim"]
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse");

        let spruce = parsed.get("spruce").expect("Should have spruce section");
        let tools = spruce
            .get("additional_tools")
            .and_then(|t| t.as_array())
            .expect("Should have additional_tools array");

        assert_eq!(tools.len(), 3);
        assert_eq!(tools[0].as_str(), Some("curl"));
        assert_eq!(tools[1].as_str(), Some("jq"));
        assert_eq!(tools[2].as_str(), Some("vim"));

        // Test roundtrip
        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        assert!(serialized.contains("additional_tools"));

        let reparsed: toml::Value = serialized.parse().expect("Should reparse");
        let spruce = reparsed.get("spruce").expect("Should have spruce section");
        let tools = spruce
            .get("additional_tools")
            .and_then(|t| t.as_array())
            .expect("Should have additional_tools array");
        assert_eq!(tools.len(), 3);
    }

    #[test]
    fn test_parse_cargo_toml_with_excludes() {
        let cargo_toml = r#"[dependencies]
serde = "1.0"

[package]
name = "test"
version = "0.1.0"
edition = "2024"

[spruce]
mode = "alpha"
namespace = "test"
excludes = ["tests", "*.log", "docs"]
"#;

        let parsed: toml::Value = cargo_toml.parse().expect("Should parse");

        let spruce = parsed.get("spruce").expect("Should have spruce section");
        let excludes = spruce
            .get("excludes")
            .and_then(|e| e.as_array())
            .expect("Should have excludes array");

        assert_eq!(excludes.len(), 3);
        assert_eq!(excludes[0].as_str(), Some("tests"));
        assert_eq!(excludes[1].as_str(), Some("*.log"));
        assert_eq!(excludes[2].as_str(), Some("docs"));

        // Test roundtrip
        let serialized = toml::to_string_pretty(&parsed).expect("Should serialize");
        assert!(serialized.contains("excludes"));

        let reparsed: toml::Value = serialized.parse().expect("Should reparse");
        let spruce = reparsed.get("spruce").expect("Should have spruce section");
        let excludes = spruce
            .get("excludes")
            .and_then(|e| e.as_array())
            .expect("Should have excludes array");
        assert_eq!(excludes.len(), 3);
    }
}
