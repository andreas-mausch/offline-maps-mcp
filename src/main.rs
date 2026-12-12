mod obf;

use anyhow::{Context, ensure};
use rmcp::{ServerHandler, ServiceExt, model::ServerConfig, tool, tool_handler, tool_router};

struct MapServer {
    inventory: String,
}

#[tool_router]
impl MapServer {
    #[tool(description = "List local OBF files and their top-level section field numbers")]
    fn list_maps(&self) -> String {
        self.inventory.clone()
    }
}

#[tool_handler]
impl ServerHandler for MapServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            rmcp::model::ServerCapabilities::builder()
                .enable_tools()
                .build(),
        )
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut inventory = Vec::new();
    for path in std::env::args_os().skip(1).map(std::path::PathBuf::from) {
        let (version, sections) =
            (|| obf::inspect(std::io::BufReader::new(std::fs::File::open(&path)?)))()
                .with_context(|| format!("cannot inspect {}", path.display()))?;
        let fields: Vec<_> = sections.iter().map(|&(field, _, _)| field).collect();
        inventory.push(format!(
            "{:?}: version {version}, sections {fields:?}",
            path
        ));
    }
    ensure!(
        !inventory.is_empty(),
        "usage: geo-osm-obf-mcp FILE.obf [FILE.obf ...]"
    );
    MapServer {
        inventory: inventory.join("\n"),
    }
    .serve(rmcp::transport::stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}
