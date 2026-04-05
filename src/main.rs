use clap::{Parser, Subcommand};
use inquire::Text;
use std::fs;
use std::path::Path;
use xshell::{cmd, Shell};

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
}

/// Generate Dockerfile content based on includes list
fn generate_dockerfile(
    project_name: &str,
    includes: &[String],
    additional_tools: &[String],
    runtime_deps: &[String],
) -> String {
    let mut dockerfile = String::new();

    // Build stage
    dockerfile.push_str("# Build stage\n");
    dockerfile.push_str("FROM rust:slim-bookworm AS builder\n\n");
    dockerfile.push_str("WORKDIR /app\n\n");
    dockerfile.push_str("# Install dependencies\n");
    dockerfile.push_str("RUN apt-get update && apt-get install -y \\\n");
    dockerfile.push_str("    pkg-config \\\n");
    dockerfile.push_str("    libssl-dev \\\n");

    // Add additional tools to build stage
    for tool in additional_tools {
        dockerfile.push_str(&format!("    {} \\\n", tool));
    }

    dockerfile.push_str("    && rm -rf /var/lib/apt/lists/*\n\n");

    // Copy dependency files first for better caching
    dockerfile.push_str("# Copy dependency files first for better caching\n");
    dockerfile.push_str("COPY Cargo.toml Cargo.lock ./\n\n");

    // Copy each included file/directory
    if !includes.is_empty() {
        dockerfile.push_str("# Copy included files and directories\n");
        for item in includes {
            dockerfile.push_str(&format!("COPY {} ./{}\n", item, item));
        }
        dockerfile.push_str("\n");
    }

    // Build the project
    dockerfile.push_str("# Build the project\n");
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { namespace } => init(namespace),
        Commands::Build => build(),
        Commands::Push => push(),
        Commands::Mode { mode } => set_mode(&mode),
    }
}

/// Discover files and directories in the current directory that could be included
fn discover_files() -> Vec<String> {
    let mut files = Vec::new();

    // Files/directories to always ignore
    const IGNORED: &[&str] = &[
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

    if let Ok(entries) = fs::read_dir(".") {
        for entry in entries.flatten() {
            let path = entry.path();
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();

            // Skip hidden files
            if name.starts_with('.') {
                continue;
            }

            // Skip ignored files/directories
            if IGNORED.iter().any(|&ignored| {
                name == ignored
                    || name.starts_with("Dockerfile.")
                    || name.starts_with("dockerfile.")
            }) {
                continue;
            }

            files.push(name);
        }
    }

    files.sort();
    files
}

/// Ask user for additional tools to install in the Dockerfile
/// Returns the list of tools (e.g., ["curl", "jq"]) and whether any new tools were added
fn ask_for_tools(
    existing_tools: &[String],
) -> Result<(Vec<String>, bool), Box<dyn std::error::Error>> {
    let mut selected = existing_tools.to_vec();
    let mut new_tools_added = false;

    println!("\n🔧 Additional tools installation:");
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
                println!("  ✓ Added '{}' to additional tools", tool);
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

    println!("\n📦 Additional runtime dependencies:");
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
                println!("  ✓ Added '{}' to runtime dependencies", dep);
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
/// Returns the list of selected files and whether any new files were added
fn ask_for_files(
    existing_includes: &[String],
) -> Result<(Vec<String>, bool), Box<dyn std::error::Error>> {
    let available_files = discover_files();
    let mut selected = existing_includes.to_vec();
    let mut new_files_added = false;

    // Filter out files that are already included
    let new_files: Vec<String> = available_files
        .into_iter()
        .filter(|f| !existing_includes.contains(f))
        .collect();

    if new_files.is_empty() {
        println!("  No new files to add.");
        return Ok((selected, false));
    }

    println!("\n📁 Select files/directories to include in the Docker build:");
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
            new_files_added = true;
        }
    }

    Ok((selected, new_files_added))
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

    // Ask for files to include (only new ones if re-running)
    let (includes, _new_files_added) = ask_for_files(&existing_includes)?;

    // Ask for additional tools to install
    let (additional_tools, _new_tools_added) = ask_for_tools(&existing_tools)?;

    // Ask for additional runtime dependencies
    let (runtime_deps, _new_runtime_deps_added) = ask_for_runtime_deps(&existing_runtime_deps)?;

    // Add or update [spruce] section with namespace, mode, includes, and additional_tools
    let mut spruce_table = toml::map::Map::new();
    spruce_table.insert(
        "namespace".to_string(),
        toml::Value::String(namespace.clone()),
    );
    spruce_table.insert("mode".to_string(), toml::Value::String("alpha".to_string()));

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

    if let toml::Value::Table(ref mut table) = cargo_toml {
        table.insert("spruce".to_string(), toml::Value::Table(spruce_table));
    }

    let updated_cargo = toml::to_string_pretty(&cargo_toml)?;
    fs::write("Cargo.toml", updated_cargo)?;
    println!("✓ Added [spruce] section to Cargo.toml");
    println!("  namespace = '{}'", namespace);
    println!("  mode = 'alpha'");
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
            println!("✓ Overwrote Dockerfile");
        } else {
            println!("  Skipped Dockerfile (kept existing)");
        }
    } else {
        // Generate new Dockerfile from template
        let dockerfile_content =
            generate_dockerfile(&project_name, &includes, &additional_tools, &runtime_deps);
        fs::write("Dockerfile", dockerfile_content)?;
        println!("✓ Created Dockerfile");
    }

    println!("\n🎉 Initialization complete!");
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
    println!("\nNext steps:");
    println!("   - Run 'spruce build' to build the image");
    println!("   - Run 'spruce push' to push to the registry");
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
        "✓ Updated Cargo.toml version: {} -> {}",
        current_version, new_version
    );
    println!("  (using '{}' mode)", mode);

    // Build Docker image
    let full_image_name = format!("{}/{}:{}", namespace, project_name, new_version);
    let latest_image_name = format!("{}/{}:latest", namespace, project_name);

    println!("\n🔨 Building Docker image: {}", full_image_name);

    cmd!(
        sh,
        "docker build -t {full_image_name} -t {latest_image_name} ."
    )
    .run()?;

    println!("✓ Successfully built image: {}", full_image_name);
    println!("✓ Tagged as: {}", latest_image_name);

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

    println!("📤 Pushing image: {}", full_image_name);

    cmd!(sh, "docker push {full_image_name}").run()?;
    println!("✓ Pushed {}", full_image_name);

    cmd!(sh, "docker push {latest_image_name}").run()?;
    println!("✓ Pushed {}", latest_image_name);

    println!("\n🎉 Push complete!");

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

    println!("✓ Set mode to '{}' in Cargo.toml [spruce] section", mode);
    match mode {
        "alpha" => println!("  Next build will bump patch version (e.g., 0.1.0 -> 0.1.1)"),
        "beta" => println!("  Next build will bump minor version (e.g., 0.1.3 -> 0.2.0)"),
        "normal" => println!("  Next build will bump patch version (e.g., 0.1.0 -> 0.1.1)"),
        _ => {}
    }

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

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS builder"));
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

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS builder"));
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

        // Check structure
        assert!(dockerfile.contains("FROM rust:slim-bookworm AS builder"));
        assert!(dockerfile.contains("FROM debian:bookworm-slim"));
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
}
