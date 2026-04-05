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

const DOCKERFILE: &str = r#"# Build stage
FROM rust:slim-bookworm AS builder

WORKDIR /app

# Install dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Copy dependency files first for better caching
COPY Cargo.toml Cargo.lock ./

# Create a dummy main.rs to build dependencies
RUN mkdir src && echo "fn main() {}" > src/main.rs
RUN cargo build --release && rm -rf src

# Copy actual source code
COPY src ./src

# Touch main.rs to force rebuild
RUN touch src/main.rs
RUN cargo build --release

# Runtime stage
FROM debian:bookworm-slim

WORKDIR /app

# Install runtime dependencies
RUN apt-get update && apt-get install -y \
    ca-certificates \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

# Copy the binary from builder
COPY --from=builder /app/target/release/{{IMAGE_NAME}} /app/

# Run the binary
ENTRYPOINT ["./{{IMAGE_NAME}}"]
"#;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();

    match cli.command {
        Commands::Init { namespace } => init(namespace),
        Commands::Build => build(),
        Commands::Push => push(),
        Commands::Mode { mode } => set_mode(&mode),
    }
}

fn init(namespace: Option<String>) -> Result<(), Box<dyn std::error::Error>> {
    // Check if Cargo.toml exists
    if !Path::new("Cargo.toml").exists() {
        eprintln!(
            "Error: No Cargo.toml found in current directory. Please run this in a Rust project."
        );
        std::process::exit(1);
    }

    // Get namespace from argument or prompt
    let namespace = match namespace {
        Some(ns) => ns,
        None => Text::new("Enter the Docker namespace (e.g., your-dockerhub-username):")
            .with_help_message("This will be used as the registry namespace")
            .prompt()?
            .trim()
            .to_string(),
    };

    if namespace.is_empty() {
        eprintln!("Error: Namespace cannot be empty");
        std::process::exit(1);
    }

    // Read and update Cargo.toml
    let cargo_content = fs::read_to_string("Cargo.toml")?;
    let mut cargo_toml: toml::Value = cargo_content.parse()?;

    let project_name: String = cargo_toml["package"]["name"]
        .as_str()
        .ok_or("Could not find package name in Cargo.toml")?
        .to_string();

    // Add or update [spruce] section with namespace and mode
    let mut spruce_table = toml::map::Map::new();
    spruce_table.insert(
        "namespace".to_string(),
        toml::Value::String(namespace.clone()),
    );
    spruce_table.insert("mode".to_string(), toml::Value::String("alpha".to_string()));

    if let toml::Value::Table(ref mut table) = cargo_toml {
        table.insert("spruce".to_string(), toml::Value::Table(spruce_table));
    }

    let updated_cargo = toml::to_string_pretty(&cargo_toml)?;
    fs::write("Cargo.toml", updated_cargo)?;
    println!("✓ Added [spruce] section to Cargo.toml");
    println!("  namespace = '{}'", namespace);
    println!("  mode = 'alpha'");

    // Handle Dockerfile
    let dockerfile_exists = Path::new("Dockerfile").exists();

    if dockerfile_exists {
        // Ask user if they want to overwrite
        let overwrite = inquire::Confirm::new("Dockerfile already exists. Overwrite it?")
            .with_default(false)
            .prompt()?;

        if overwrite {
            let dockerfile_content = DOCKERFILE.replace("{{IMAGE_NAME}}", &project_name);
            fs::write("Dockerfile", dockerfile_content)?;
            println!("✓ Overwrote Dockerfile");
        } else {
            println!("  Skipped Dockerfile (kept existing)");
        }
    } else {
        // Generate new Dockerfile from template
        let dockerfile_content = DOCKERFILE.replace("{{IMAGE_NAME}}", &project_name);
        fs::write("Dockerfile", dockerfile_content)?;
        println!("✓ Created Dockerfile");
    }

    println!("\n🎉 Initialization complete!");
    println!("   Image name: {}/{}", namespace, project_name);
    println!("\nThe [spruce] section in Cargo.toml now contains:");
    println!(
        "   namespace = \"{}\"  # Docker registry namespace",
        namespace
    );
    println!("   mode = \"alpha\"       # version bump mode (alpha/beta/normal)");
    println!("\nNext steps:");
    println!("   - Run 'spruce build' to build the image");
    println!("   - Run 'spruce push' to push to the registry");
    println!("   - Run 'spruce mode <alpha|beta|normal>' to change mode");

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
}
