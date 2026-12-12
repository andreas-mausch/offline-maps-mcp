mod obf;
mod poi;

use anyhow::{Context, ensure};
use rmcp::{ServerHandler, ServiceExt, model::ServerConfig, tool, tool_handler, tool_router};

struct MapServer {
    inventory: String,
    pois: Vec<poi::Poi>,
}

#[tool_router]
impl MapServer {
    #[tool(description = "Search local points of interest by name or subtype")]
    fn search_pois(
        &self,
        rmcp::handler::server::wrapper::Parameters(query): rmcp::handler::server::wrapper::Parameters<PoiQuery>,
    ) -> String {
        let needle = query.query.trim().to_lowercase();
        if needle.is_empty() {
            return "A nonempty query is required".into();
        }
        self.pois
            .iter()
            .filter(|p| {
                p.name.to_lowercase().contains(&needle)
                    || p.categories
                        .iter()
                        .any(|(_, subtype)| subtype.to_lowercase() == needle)
            })
            .take(30)
            .map(|p| format!("{} ({:.6}, {:.6}) {:?}", p.name, p.lat, p.lon, p.categories))
            .collect::<Vec<_>>()
            .join("\n")
    }
    #[tool(description = "List local OBF files and their top-level section field numbers")]
    fn list_maps(&self) -> String {
        self.inventory.clone()
    }
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
struct PoiQuery {
    query: String,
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
    let mut pois = Vec::new();
    for path in std::env::args_os().skip(1).map(std::path::PathBuf::from) {
        let (version, sections) =
            (|| obf::inspect(std::io::BufReader::new(std::fs::File::open(&path)?)))()
                .with_context(|| format!("cannot inspect {}", path.display()))?;
        let fields: Vec<_> = sections.iter().map(|&(field, _, _)| field).collect();
        for (_, offset, size) in sections.into_iter().filter(|s| s.0 == 8) {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(&path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            file.take(size).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 == size, "truncated POI section");
            poi::read(&bytes, &mut pois)
                .with_context(|| format!("cannot decode POIs in {}", path.display()))?;
        }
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
        pois,
    }
    .serve(rmcp::transport::stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}
