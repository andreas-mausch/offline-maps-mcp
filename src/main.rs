mod address;
mod obf;
mod poi;

use anyhow::{Context, ensure};
use rmcp::{ServerHandler, ServiceExt, model::ServerConfig, tool, tool_handler, tool_router};

struct MapServer {
    inventory: String,
    pois: Vec<poi::Poi>,
    addresses: Vec<address::Address>,
}

#[tool_router]
impl MapServer {
    #[tool(description = "Search local building addresses by street and house number")]
    fn search_addresses(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            PoiQuery,
        >,
    ) -> String {
        let needle = q.query.trim().to_lowercase();
        if needle.is_empty() {
            return String::new();
        }
        self.addresses
            .iter()
            .filter(|a| a.label.to_lowercase().contains(&needle))
            .take(30)
            .map(address::Address::display)
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[tool(description = "Find the nearest mapped building address within the given radius")]
    fn reverse_geocode(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            ReverseQuery,
        >,
    ) -> Result<String, rmcp::ErrorData> {
        if !(-90.0..=90.0).contains(&q.lat)
            || !(-180.0..=180.0).contains(&q.lon)
            || !q.radius_m.is_finite()
            || q.radius_m <= 0.0
        {
            return Err(rmcp::ErrorData::invalid_params(
                "Expected valid coordinates and a positive radius",
                None,
            ));
        }
        Ok(self
            .addresses
            .iter()
            .filter_map(|a| {
                let d = distance(q.lat, q.lon, a.lat, a.lon);
                (d <= q.radius_m).then_some((d, a))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map_or_else(
                || "No mapped address within radius".into(),
                |(d, a)| format!("{}, {:.1} m", a.display(), d),
            ))
    }
    #[tool(
        description = "Find all local POIs of an exact subtype within a radius in metres, nearest first"
    )]
    fn nearby_pois(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            NearbyQuery,
        >,
    ) -> Result<String, rmcp::ErrorData> {
        if !(-90.0..=90.0).contains(&q.lat)
            || !(-180.0..=180.0).contains(&q.lon)
            || !q.radius_m.is_finite()
            || q.radius_m <= 0.0
            || q.subtype.trim().is_empty()
        {
            return Err(rmcp::ErrorData::invalid_params(
                "Expected valid coordinates, positive radius and a subtype",
                None,
            ));
        }
        let mut hits = self
            .pois
            .iter()
            .filter(|p| {
                p.categories
                    .iter()
                    .any(|(_, s)| s.eq_ignore_ascii_case(q.subtype.trim()))
            })
            .filter_map(|p| {
                let d = distance(q.lat, q.lon, p.lat, p.lon);
                (d <= q.radius_m).then_some((d, p))
            })
            .collect::<Vec<_>>();
        hits.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(hits
            .into_iter()
            .map(|(d, p)| format!("{} ({:.6}, {:.6}), {:.1} m", p.name, p.lat, p.lon, d))
            .collect::<Vec<_>>()
            .join("\n"))
    }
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

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct NearbyQuery {
    lat: f64,
    lon: f64,
    radius_m: f64,
    subtype: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReverseQuery {
    lat: f64,
    lon: f64,
    radius_m: f64,
}

fn distance(lat: f64, lon: f64, other_lat: f64, other_lon: f64) -> f64 {
    let a = ((other_lat - lat).to_radians() / 2.0).sin().powi(2)
        + lat.to_radians().cos()
            * other_lat.to_radians().cos()
            * ((other_lon - lon).to_radians() / 2.0).sin().powi(2);
    12_742_000.0 * a.clamp(0.0, 1.0).sqrt().asin()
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
    let mut addresses = Vec::new();
    for path in std::env::args_os().skip(1).map(std::path::PathBuf::from) {
        let (version, sections) =
            (|| obf::inspect(std::io::BufReader::new(std::fs::File::open(&path)?)))()
                .with_context(|| format!("cannot inspect {}", path.display()))?;
        let fields: Vec<_> = sections.iter().map(|&(field, _, _)| field).collect();
        for (field, offset, size) in sections.into_iter().filter(|s| matches!(s.0, 7 | 8)) {
            use std::io::{Read, Seek, SeekFrom};
            let mut file = std::fs::File::open(&path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            file.take(size).read_to_end(&mut bytes)?;
            ensure!(bytes.len() as u64 == size, "truncated OBF section");
            match field {
                7 => address::read(&bytes, &mut addresses),
                _ => poi::read(&bytes, &mut pois),
            }
            .with_context(|| format!("cannot decode section {field} in {}", path.display()))?;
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
        addresses,
    }
    .serve(rmcp::transport::stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}
