mod address;
mod cache;
mod filters;
mod obf;
mod poi;
mod routing;
mod transit;

use anyhow::{Context, ensure};
use rmcp::handler::server::wrapper::Json;
use rmcp::{ServerHandler, ServiceExt, model::ServerConfig, tool, tool_handler, tool_router};
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::OnceLock;

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Hits<T> {
    hits: Vec<T>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Match<T> {
    hit: Option<T>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Nearby<T> {
    #[serde(flatten)]
    place: T,
    distance_m: f64,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
struct MapInfo {
    path: String,
    version: u64,
    sections: Vec<u64>,
    /// Number of Hierarchical Highway routing sections present, not used for routing.
    hh_routing_sections: usize,
    created_at: Option<String>,
    #[serde(flatten, skip_serializing_if = "Option::is_none")]
    coverage: Option<Coverage>,
}

#[derive(Clone, Default, serde::Serialize, schemars::JsonSchema)]
struct Coverage {
    routing_blocks: usize,
    routing_roads: usize,
    encoded_turn_restrictions: usize,
    transit_routes: usize,
    transit_routes_with_stops: usize,
    transit_routes_with_schedules: usize,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Maps {
    maps: Vec<MapInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    route_types: Option<RouteTypes>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct MapQuery {
    #[serde(default)]
    details: bool,
}

#[derive(Clone, serde::Serialize, schemars::JsonSchema)]
struct RouteTypes {
    car: std::collections::BTreeSet<String>,
    bicycle: std::collections::BTreeSet<String>,
    foot: std::collections::BTreeSet<String>,
    transit: std::collections::BTreeSet<String>,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Article {
    name: String,
    language: String,
    html: String,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct AddressHit {
    label: String,
    /// Street name as stored in the OBF index, including any qualifiers.
    street: String,
    house_number: String,
    /// Parent group in the OBF address index, not necessarily the postal locality.
    obf_address_group: String,
    postcode: String,
    lat: f64,
    lon: f64,
}

impl From<&address::Address> for AddressHit {
    fn from(a: &address::Address) -> Self {
        Self {
            label: a.label(),
            street: a.street.to_string(),
            house_number: a.house_number.clone(),
            obf_address_group: a.obf_address_group.to_string(),
            postcode: a.postcode.clone(),
            lat: a.lat,
            lon: a.lon,
        }
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct Category {
    category: String,
    subtype: String,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct PoiHit {
    name: String,
    /// OBF reference of a motorway junction, e.g. its signed number.
    #[serde(rename = "ref")]
    #[serde(skip_serializing_if = "Option::is_none")]
    junction_ref: Option<String>,
    categories: Vec<Category>,
    lat: f64,
    lon: f64,
}

impl From<&poi::Poi> for PoiHit {
    fn from(p: &poi::Poi) -> Self {
        Self {
            name: p.name.clone(),
            junction_ref: p.junction_ref.clone(),
            categories: p
                .categories
                .iter()
                .map(|(category, subtype)| Category {
                    category: category.clone(),
                    subtype: subtype.clone(),
                })
                .collect(),
            lat: p.lat,
            lon: p.lon,
        }
    }
}

#[derive(serde::Serialize, schemars::JsonSchema)]
struct RouteOutput {
    profile: routing::Profile,
    #[serde(flatten)]
    result: RouteResult,
}

#[derive(serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
enum RouteResult {
    Road {
        distance_m: f64,
        /// Car only: estimate using street classes, not traffic or posted speed limits.
        #[serde(skip_serializing_if = "Option::is_none")]
        estimated_duration_s: Option<f64>,
        maneuvers: Vec<routing::Maneuver>,
        #[serde(skip_serializing_if = "Option::is_none")]
        geometry: Option<Vec<routing::Coordinates>>,
    },
    Transit {
        itineraries: Vec<transit::Itinerary>,
        schedule_checked: bool,
        walking_paths_checked: bool,
    },
    NoRoute,
}

struct MapServer {
    poi_cache: poi::TileCache,
    maps: Vec<MapFile>,
    reverse_index: Deferred<Vec<Vec<address::StreetIndexRef>>>,
    routing_sections: Deferred<Vec<(usize, routing::Section)>>,
    transit: Deferred<TransitData>,
}

enum MapBlock {
    Road(routing::Graph),
    Poi(Vec<poi::Poi>),
    Address(Vec<address::Address>),
}

impl MapBlock {
    fn road(&self) -> &routing::Graph {
        let Self::Road(graph) = self else {
            unreachable!()
        };
        graph
    }
}

impl MapServer {
    fn transit_walk(
        &self,
        from: routing::Coordinates,
        to: &[routing::Coordinates],
        limit: f64,
    ) -> anyhow::Result<Vec<Option<routing::RoadRoute>>> {
        let p = routing::tile_origin(routing::search_area(from, from, 0.).0);
        let long = limit > 400.;
        let key = (
            usize::MAX - 1,
            (u64::from(p.0) << 32) | u64::from(p.1) | (u64::from(long) << 63),
        );
        let block = if let Some(block) = self.poi_cache.get(&key) {
            block
        } else {
            let d = routing::TILE_SIZE - 1;
            // The snapped start lies within 100 m, and the longest transit
            // walk is 1600 m. Leave extra room for coordinate rounding.
            let area = routing::search_area(
                routing::coords(p),
                routing::coords((p.0 + d, p.1 + d)),
                if long { 1800. } else { 600. },
            );
            let graph = self.road_area(routing::Profile::Foot, area)?;
            let weight = graph.weight();
            let block = std::sync::Arc::new(MapBlock::Road(graph));
            self.poi_cache.insert(key, block.clone(), weight);
            block
        };
        Ok(block.road().walks(from, to, limit))
    }
    fn road_area(
        &self,
        profile: routing::Profile,
        area: (routing::Point, routing::Point),
    ) -> anyhow::Result<routing::Graph> {
        let mut graphs = routing::Graphs::for_profile(profile);
        graphs.restrict(area);
        let sections = self
            .routing_sections
            .get_or_init(|| {
                let mut sections = Vec::new();
                for (index, map) in self.maps.iter().enumerate() {
                    let mut routing = map.sections.iter().filter(|s| s.0 == 9).peekable();
                    if routing.peek().is_none() {
                        continue;
                    }
                    let mut reader = obf::Reader::new(std::fs::File::open(&map.path)?)?;
                    for &(_, offset, size) in routing {
                        sections.push((
                            index,
                            routing::Section::read(&mut reader, offset, size, |_, _| Ok(()))
                                .with_context(|| {
                                    format!("cannot read routing bounds in {}", map.path.display())
                                })?,
                        ));
                    }
                }
                Ok(sections)
            })
            .as_ref()
            .map_err(|e| anyhow::anyhow!("{e:#}"))?;
        for &(index, ref section) in sections {
            if section.intersects(area) {
                let map = &self.maps[index];
                section.decode(
                    &mut obf::Reader::new(std::fs::File::open(&map.path)?)?,
                    &mut graphs,
                    Some(area),
                )?;
            }
        }
        graphs.index_vertices();
        Ok(graphs.into_graph(profile))
    }

    fn road_tile(
        &self,
        profile: routing::Profile,
        p: routing::Point,
    ) -> anyhow::Result<std::sync::Arc<MapBlock>> {
        let p = routing::tile_origin(p);
        let key = (
            usize::MAX,
            ((profile as u64) << 62) | ((p.0 as u64) << 31) | p.1 as u64,
        );
        if let Some(block) = self.poi_cache.get(&key) {
            return Ok(block);
        }
        let d = routing::TILE_SIZE - 1;
        let graph = self.road_area(profile, (p, (p.0 + d, p.1 + d)))?;
        let weight = graph.weight();
        let block = std::sync::Arc::new(MapBlock::Road(graph));
        self.poi_cache.insert(key, block.clone(), weight);
        Ok(block)
    }

    fn find_road(
        &self,
        profile: routing::Profile,
        start: routing::Coordinates,
        end: routing::Coordinates,
        filters: &filters::TypeFilters,
    ) -> anyhow::Result<Option<routing::RoadRoute>> {
        let Some(a) = self
            .road_area(profile, routing::search_area(start, start, 101.))?
            .snap(start, false, filters)
        else {
            return Ok(None);
        };
        let Some(b) = self
            .road_area(profile, routing::search_area(end, end, 101.))?
            .snap(end, true, filters)
        else {
            return Ok(None);
        };
        routing::Graph::search(a, b, profile, filters, |p| self.road_tile(profile, p))
    }
    fn cache_addresses(
        &self,
        key: (usize, u64),
        addresses: Vec<address::Address>,
    ) -> std::sync::Arc<MapBlock> {
        let weight = addresses.capacity() * size_of::<address::Address>()
            + addresses
                .iter()
                .map(|a| {
                    a.street.len()
                        + a.house_number.capacity()
                        + a.postcode.capacity()
                        + a.obf_address_group.len()
                })
                .sum::<usize>();
        let block = std::sync::Arc::new(MapBlock::Address(addresses));
        self.poi_cache.insert(key, block.clone(), weight);
        block
    }
}

type Deferred<T> = OnceLock<anyhow::Result<T>>;

struct MapFile {
    path: PathBuf,
    sections: Vec<obf::Section>,
    info: MapInfo,
}

struct Routes {
    types: RouteTypes,
    coverage: Vec<Coverage>,
}

struct TransitData {
    modes: std::collections::BTreeSet<String>,
    coverage: Vec<transit::Coverage>,
    lines: Vec<transit::Line>,
}

fn deferred<T>(
    cell: &Deferred<T>,
    load: impl FnOnce() -> anyhow::Result<T>,
) -> Result<&T, rmcp::ErrorData> {
    cell.get_or_init(load)
        .as_ref()
        .map_err(|e| rmcp::ErrorData::internal_error(format!("{e:#}"), None))
}

fn validate_route_types(
    filters: &filters::TypeFilters,
    types: &std::collections::BTreeSet<String>,
) -> Result<(), rmcp::ErrorData> {
    if let Some(value) = filters.values().find(|value| !types.contains(*value)) {
        return Err(rmcp::ErrorData::invalid_params(
            format!("Unknown route type {value:?}; call list_maps with details: true"),
            None,
        ));
    }
    Ok(())
}

#[tool_router]
impl MapServer {
    #[tool(
        description = "Find an offline route for car, bicycle, foot, or transit. Road turn restrictions and transit schedules are not checked."
    )]
    fn route(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            RouteQuery,
        >,
    ) -> Result<Json<RouteOutput>, rmcp::ErrorData> {
        for (lat, lon) in [(q.start_lat, q.start_lon), (q.end_lat, q.end_lon)] {
            if !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
                return Err(rmcp::ErrorData::invalid_params(
                    "Expected valid coordinates",
                    None,
                ));
            }
        }
        let start = (q.start_lat, q.start_lon);
        let end = (q.end_lat, q.end_lon);
        if q.filters.is_some() && q.transit_modes.is_some() {
            return Err(rmcp::ErrorData::invalid_params(
                "Use filters or transit_modes, not both",
                None,
            ));
        }
        let transit = if matches!(q.profile, routing::Profile::Transit) {
            Some(deferred(&self.transit, || load_transit(&self.maps, true))?)
        } else {
            None
        };
        let inventory;
        let types = if let Some(transit) = transit {
            Some(&transit.modes)
        } else if q.filters.is_some() {
            inventory = load_routes(&self.maps, None)
                .map_err(|e| rmcp::ErrorData::internal_error(format!("{e:#}"), None))?;
            Some(match q.profile {
                routing::Profile::Car => &inventory.types.car,
                routing::Profile::Bicycle => &inventory.types.bicycle,
                _ => &inventory.types.foot,
            })
        } else {
            None
        };
        if let (Some(filters), Some(types)) = (&q.filters, types) {
            validate_route_types(filters, types)?;
        }
        let legacy_used = q.transit_modes.is_some();
        let filters = q.filters.unwrap_or(filters::TypeFilters {
            include: q.transit_modes,
            ..Default::default()
        });
        let result = if q.profile != routing::Profile::Transit {
            if legacy_used {
                return Err(rmcp::ErrorData::invalid_params(
                    "transit_modes requires the transit profile",
                    None,
                ));
            }
            self.find_road(q.profile, start, end, &filters)
                .map_err(|e| rmcp::ErrorData::internal_error(format!("{e:#}"), None))?
                .map(|mut route| {
                    if q.profile == routing::Profile::Car {
                        for step in &mut route.directions {
                            for transition in [
                                &mut step.motorway_entry,
                                &mut step.motorway_interchange,
                                &mut step.motorway_exit,
                            ]
                            .into_iter()
                            .filter_map(Option::as_mut)
                            {
                                transition.nearby_junction =
                                    self.motorway_junction(transition.ramp_ends);
                            }
                        }
                    }
                    RouteResult::Road {
                        distance_m: route.meters,
                        estimated_duration_s: route.estimated_duration_s,
                        maneuvers: route.directions,
                        geometry: q.include_geometry.then_some(route.points),
                    }
                })
        } else {
            let mut error = None;
            let itineraries = transit::itineraries(
                &transit.unwrap().lines,
                start,
                end,
                q.include_geometry,
                &filters,
                |a, b, limit| match self.transit_walk(a, b, limit) {
                    Ok(route) => route,
                    Err(e) => {
                        error = Some(e);
                        vec![None; b.len()]
                    }
                },
            );
            if let Some(e) = error {
                return Err(rmcp::ErrorData::internal_error(format!("{e:#}"), None));
            }
            (!itineraries.is_empty()).then_some(RouteResult::Transit {
                itineraries,
                schedule_checked: false,
                walking_paths_checked: true,
            })
        };
        Ok(Json(RouteOutput {
            profile: q.profile,
            result: result.unwrap_or(RouteResult::NoRoute),
        }))
    }
    #[tool(description = "Read offline Wikipedia article HTML by place name and language code")]
    fn search_wiki(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            WikiQuery,
        >,
    ) -> Result<Json<Match<Article>>, rmcp::ErrorData> {
        let query = q.query.trim().to_lowercase();
        if query.is_empty() || q.language.trim().is_empty() {
            return Err(rmcp::ErrorData::invalid_params(
                "Expected a place name and language",
                None,
            ));
        }
        let mut best = None;
        let mut find = |block: &[poi::Poi], exact_only: bool| {
            for p in block {
                let name = p.name.to_lowercase();
                let exact = name == query;
                // An exact match may replace a partial one; a partial match
                // only counts while nothing was found yet.
                if (exact || (!exact_only && name.contains(&query) && best.is_none()))
                    && let Some((language, body)) = p
                        .articles
                        .iter()
                        .find(|(lang, _)| lang.eq_ignore_ascii_case(q.language.trim()))
                {
                    best = Some((p.name.clone(), language.clone(), body.clone()));
                    if exact {
                        return ControlFlow::Break(());
                    }
                }
            }
            ControlFlow::Continue(())
        };
        // An indexed exact match needs no substring scan. Keep the scan
        // for partial titles and maps without a usable name index.
        let indexed = poi::name_tokens(&query)
            .max_by_key(String::len)
            .is_some_and(|needle| {
                let mut exact = false;
                let result = visit_pois(
                    &self.maps,
                    poi::Selection::NamePrefix(&needle),
                    None,
                    |block| {
                        let found = find(block, true);
                        exact |= found.is_break();
                        found
                    },
                );
                result.is_ok() && exact
            });
        if !indexed {
            visit_pois(&self.maps, poi::Selection::All, None, |block| {
                find(block, false)
            })?;
        }
        let Some((name, language, body)) = best else {
            return Ok(Json(Match { hit: None }));
        };
        let body =
            wiki_body(&body).map_err(|e| rmcp::ErrorData::internal_error(e.to_string(), None))?;
        Ok(Json(Match {
            hit: Some(Article {
                name,
                language,
                html: body,
            }),
        }))
    }
    #[tool(description = "Search local building addresses by street and house number")]
    fn search_addresses(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            PoiQuery,
        >,
    ) -> Result<Json<Hits<AddressHit>>, rmcp::ErrorData> {
        let needle = q.query.trim().to_lowercase();
        if needle.is_empty() {
            return Ok(Json(Hits { hits: Vec::new() }));
        }
        let mut hits = Vec::new();
        for (i, map) in self.maps.iter().enumerate() {
            let result = (|| -> anyhow::Result<()> {
                let mut file = std::io::BufReader::new(std::fs::File::open(&map.path)?);
                for &(_, offset, size) in map.sections.iter().filter(|s| s.0 == 7) {
                    for (street, city) in address::find_streets(&mut file, offset, size, &needle)? {
                        let bounds = offset..offset + size;
                        let (payload, _) =
                            address::record_payload(&mut file, street, bounds.clone())?;
                        let block = if let Some(block) = self.poi_cache.get(&(i, payload)) {
                            block
                        } else {
                            self.cache_addresses(
                                (i, payload),
                                address::read_named_street(&mut file, street, city, bounds)?,
                            )
                        };
                        let MapBlock::Address(addresses) = &*block else {
                            unreachable!()
                        };
                        hits.extend(
                            addresses
                                .iter()
                                .filter(|a| a.label().to_lowercase().contains(&needle))
                                .take(30 - hits.len())
                                .map(AddressHit::from),
                        );
                        if hits.len() == 30 {
                            return Ok(());
                        }
                    }
                }
                Ok(())
            })();
            result.map_err(|e| {
                rmcp::ErrorData::internal_error(
                    format!("cannot search addresses in {}: {e:#}", map.path.display()),
                    None,
                )
            })?;
            if hits.len() == 30 {
                break;
            }
        }
        Ok(Json(Hits { hits }))
    }

    #[tool(description = "Find the nearest mapped building address within the given radius")]
    fn reverse_geocode(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            ReverseQuery,
        >,
    ) -> Result<Json<Match<Nearby<AddressHit>>>, rmcp::ErrorData> {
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
        let index = deferred(&self.reverse_index, || load_reverse_index(&self.maps))?;
        let area = poi::Area::around(q.lat, q.lon, q.radius_m);
        let mut hit: Option<Nearby<AddressHit>> = None;
        for (i, (map, streets)) in self.maps.iter().zip(index).enumerate() {
            let mut file = None;
            for street in streets.iter().filter(|s| s.intersects(&area)) {
                let key = (i, street.offset);
                let block = if let Some(block) = self.poi_cache.get(&key) {
                    block
                } else {
                    let addresses = (|| -> anyhow::Result<_> {
                        if file.is_none() {
                            file = Some(std::io::BufReader::new(std::fs::File::open(&map.path)?));
                        }
                        street.read(file.as_mut().unwrap())
                    })()
                    .map_err(|e| {
                        rmcp::ErrorData::internal_error(
                            format!("cannot read addresses in {}: {e:#}", map.path.display()),
                            None,
                        )
                    })?;
                    self.cache_addresses(key, addresses)
                };
                let MapBlock::Address(addresses) = &*block else {
                    unreachable!()
                };
                for a in addresses {
                    let d = distance(q.lat, q.lon, a.lat, a.lon);
                    if d <= q.radius_m && hit.as_ref().is_none_or(|h| d < h.distance_m) {
                        hit = Some(Nearby {
                            place: a.into(),
                            distance_m: d,
                        });
                    }
                }
            }
        }
        Ok(Json(Match { hit }))
    }
    fn motorway_junction(
        &self,
        ramp_ends: [routing::Coordinates; 2],
    ) -> Option<routing::NearbyJunction> {
        let mut best: Option<routing::NearbyJunction> = None;
        for (i, (lat, lon)) in ramp_ends.into_iter().enumerate() {
            if i == 1 && ramp_ends[0] == ramp_ends[1] {
                break;
            }
            let hits = self
                .collect_nearby_pois(lat, lon, 150.0, &["motorway_junction".into()])
                .ok()?;
            for hit in hits.into_iter().filter(|hit| !hit.place.name.is_empty()) {
                if let Some(current) = &mut best {
                    if current.name != hit.place.name {
                        return None;
                    }
                    if let Some(reference) = hit.place.junction_ref {
                        if current
                            .junction_ref
                            .as_ref()
                            .is_some_and(|r| r != &reference)
                        {
                            return None;
                        }
                        current.junction_ref = Some(reference);
                    }
                    current.distance_m = current.distance_m.min(hit.distance_m);
                    continue;
                }
                best = Some(routing::NearbyJunction {
                    name: hit.place.name,
                    junction_ref: hit.place.junction_ref,
                    distance_m: hit.distance_m,
                });
            }
        }
        best
    }

    #[tool(
        description = "Find local POIs within a radius in metres, nearest first. Optionally filter by any of several exact subtypes."
    )]
    fn nearby_pois(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            NearbyQuery,
        >,
    ) -> Result<Json<Hits<Nearby<PoiHit>>>, rmcp::ErrorData> {
        validate_radius(q.lat, q.lon, q.radius_m)?;
        if q.subtypes.iter().any(|s| s.trim().is_empty()) {
            return Err(rmcp::ErrorData::invalid_params(
                "Expected nonempty subtype names",
                None,
            ));
        }
        let limit = nearby_limit(q.limit)?;
        let mut hits = self.collect_nearby_pois(q.lat, q.lon, q.radius_m, &q.subtypes)?;
        hits.truncate(limit);
        Ok(Json(Hits { hits }))
    }

    #[tool(
        description = "List nearby public transport stops and the offline mapped lines and directions serving them, nearest first. No destination, timetable, or live service data."
    )]
    fn nearby_transit(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            NearbyTransitQuery,
        >,
    ) -> Result<Json<Hits<Nearby<transit::StopHit>>>, rmcp::ErrorData> {
        validate_radius(q.lat, q.lon, q.radius_m)?;
        let limit = nearby_limit(q.limit)?;
        let transit = deferred(&self.transit, || load_transit(&self.maps, true))?;
        validate_route_types(&q.filters, &transit.modes)?;
        let mut hits =
            transit::nearby_stops(&transit.lines, (q.lat, q.lon), q.radius_m, &q.filters);
        hits.truncate(limit);
        Ok(Json(Hits { hits }))
    }

    fn collect_nearby_pois(
        &self,
        lat: f64,
        lon: f64,
        radius_m: f64,
        subtypes: &[String],
    ) -> Result<Vec<Nearby<PoiHit>>, rmcp::ErrorData> {
        let mut hits = Vec::new();
        let area = poi::Area::around(lat, lon, radius_m);
        visit_pois(
            &self.maps,
            poi::Selection::Area(&area),
            Some(&self.poi_cache),
            |block| {
                hits.extend(
                    block
                        .iter()
                        .filter(|p| {
                            subtypes.is_empty()
                                || p.categories.iter().any(|(_, s)| {
                                    subtypes.iter().any(|t| s.eq_ignore_ascii_case(t.trim()))
                                })
                        })
                        .filter_map(|p| {
                            let d = distance(lat, lon, p.lat, p.lon);
                            (d <= radius_m).then(|| Nearby {
                                place: p.into(),
                                distance_m: d,
                            })
                        }),
                );
                ControlFlow::Continue(())
            },
        )?;
        hits.sort_by(|a, b| a.distance_m.total_cmp(&b.distance_m));
        Ok(hits)
    }
    #[tool(description = "Quickly search local POI names by word prefix using the OBF name index")]
    fn search_pois_by_name(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            PoiQuery,
        >,
    ) -> Result<Json<Hits<PoiHit>>, rmcp::ErrorData> {
        let tokens: Vec<_> = poi::name_tokens(&q.query).collect();
        let Some(needle) = tokens.iter().max_by_key(|word| word.len()) else {
            return Err(rmcp::ErrorData::invalid_params(
                "Expected a name with at least one word",
                None,
            ));
        };
        let mut hits = Vec::new();
        visit_pois(
            &self.maps,
            poi::Selection::NamePrefix(needle),
            Some(&self.poi_cache),
            |block| {
                for p in block {
                    let words: Vec<_> = poi::name_tokens(&p.name).collect();
                    if tokens
                        .iter()
                        .all(|token| words.iter().any(|word| word.starts_with(token)))
                    {
                        hits.push(PoiHit::from(p));
                        if hits.len() == 30 {
                            return ControlFlow::Break(());
                        }
                    }
                }
                ControlFlow::Continue(())
            },
        )?;
        Ok(Json(Hits { hits }))
    }

    #[tool(
        description = "Search local points of interest by name substring or exact subtype (full scan)"
    )]
    fn search_pois(
        &self,
        rmcp::handler::server::wrapper::Parameters(query): rmcp::handler::server::wrapper::Parameters<PoiQuery>,
    ) -> Result<Json<Hits<PoiHit>>, rmcp::ErrorData> {
        let needle = query.query.trim().to_lowercase();
        if needle.is_empty() {
            return Err(rmcp::ErrorData::invalid_params(
                "A nonempty query is required",
                None,
            ));
        }
        let mut hits = Vec::new();
        visit_pois(&self.maps, poi::Selection::All, None, |block| {
            hits.extend(
                block
                    .iter()
                    .filter(|p| {
                        p.name.to_lowercase().contains(&needle)
                            || p.categories
                                .iter()
                                .any(|(_, subtype)| subtype.to_lowercase() == needle)
                    })
                    .take(30 - hits.len())
                    .map(PoiHit::from),
            );
            if hits.len() == 30 {
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        })?;
        Ok(Json(Hits { hits }))
    }
    #[tool(
        description = "List local OBF files. Set details to true to load routing coverage and filter types"
    )]
    fn list_maps(
        &self,
        rmcp::handler::server::wrapper::Parameters(q): rmcp::handler::server::wrapper::Parameters<
            MapQuery,
        >,
    ) -> Result<Json<Maps>, rmcp::ErrorData> {
        let mut maps: Vec<_> = self.maps.iter().map(|map| map.info.clone()).collect();
        let route_types = if q.details {
            let inventory = OnceLock::new();
            let routes = deferred(&inventory, || load_routes(&self.maps, None))?;
            let transit_inventory = OnceLock::new();
            let transit = if let Some(Ok(transit)) = self.transit.get() {
                transit
            } else {
                deferred(&transit_inventory, || load_transit(&self.maps, false))?
            };
            for ((map, coverage), public_transport) in
                maps.iter_mut().zip(&routes.coverage).zip(&transit.coverage)
            {
                let mut coverage = coverage.clone();
                coverage.transit_routes = public_transport.routes;
                coverage.transit_routes_with_stops = public_transport.with_stops;
                coverage.transit_routes_with_schedules = public_transport.with_schedule;
                map.coverage = Some(coverage);
            }
            let mut types = routes.types.clone();
            types.transit = transit.modes.clone();
            Some(types)
        } else {
            None
        };
        Ok(Json(Maps { maps, route_types }))
    }
}

#[derive(serde::Deserialize, rmcp::schemars::JsonSchema)]
struct PoiQuery {
    query: String,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct RouteQuery {
    #[serde(default)]
    profile: routing::Profile,
    /// Hard type filters for the selected profile. See list_maps.route_types for valid values.
    filters: Option<filters::TypeFilters>,
    /// Transit only: allowed OBF route types, e.g. ["subway"] or ["subway", "bus"]. Omit to allow all types. An empty list allows none.
    transit_modes: Option<Vec<String>>,
    /// Include road and walking geometry as [latitude, longitude] pairs.
    #[serde(default)]
    include_geometry: bool,
    start_lat: f64,
    start_lon: f64,
    end_lat: f64,
    end_lon: f64,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct WikiQuery {
    query: String,
    language: String,
}

fn wiki_body(body: &str) -> anyhow::Result<String> {
    use std::io::Read;
    const MAX_ARTICLE_BYTES: usize = 2 * 1024 * 1024;
    let Some(encoded) = body.strip_prefix(" gz ") else {
        ensure!(
            body.len() <= MAX_ARTICLE_BYTES,
            "Wiki article exceeds size limit"
        );
        return Ok(body.into());
    };
    let bytes = encoded
        .chars()
        .map(|ch| {
            let signed = i8::try_from(ch as i32 - 160).context("Invalid OsmAnd gzip character")?;
            Ok(signed as u8)
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut text = String::new();
    flate2::read::GzDecoder::new(bytes.as_slice())
        .take(MAX_ARTICLE_BYTES as u64 + 1)
        .read_to_string(&mut text)?;
    ensure!(
        text.len() <= MAX_ARTICLE_BYTES,
        "Wiki article exceeds size limit"
    );
    Ok(text)
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct NearbyQuery {
    lat: f64,
    lon: f64,
    radius_m: f64,
    /// Match any listed subtype (case-insensitive). Omit or use [] for all types.
    #[serde(default)]
    subtypes: Vec<String>,
    /// Maximum number of nearest hits. Defaults to 30.
    #[schemars(range(min = 1))]
    limit: Option<usize>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct NearbyTransitQuery {
    lat: f64,
    lon: f64,
    radius_m: f64,
    /// Maximum number of nearest stops. Defaults to 30.
    #[schemars(range(min = 1))]
    limit: Option<usize>,
    /// Exact OBF transit route type filters. See list_maps.route_types.transit.
    #[serde(default)]
    filters: filters::TypeFilters,
}

fn validate_radius(lat: f64, lon: f64, radius_m: f64) -> Result<(), rmcp::ErrorData> {
    if !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
        || !radius_m.is_finite()
        || radius_m <= 0.0
    {
        return Err(rmcp::ErrorData::invalid_params(
            "Expected valid coordinates and a positive radius",
            None,
        ));
    }
    Ok(())
}

fn nearby_limit(limit: Option<usize>) -> Result<usize, rmcp::ErrorData> {
    match limit {
        Some(0) => Err(rmcp::ErrorData::invalid_params(
            "Expected a positive limit",
            None,
        )),
        limit => Ok(limit.unwrap_or(30)),
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReverseQuery {
    lat: f64,
    lon: f64,
    radius_m: f64,
}

const EARTH_RADIUS_M: f64 = 6_371_000.0;

fn distance(lat: f64, lon: f64, other_lat: f64, other_lon: f64) -> f64 {
    let a = ((other_lat - lat).to_radians() / 2.0).sin().powi(2)
        + lat.to_radians().cos()
            * other_lat.to_radians().cos()
            * ((other_lon - lon).to_radians() / 2.0).sin().powi(2);
    2.0 * EARTH_RADIUS_M * a.clamp(0.0, 1.0).sqrt().asin()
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

fn visit_pois(
    maps: &[MapFile],
    selection: poi::Selection<'_>,
    cache: Option<&poi::TileCache>,
    mut visitor: impl FnMut(&[poi::Poi]) -> ControlFlow<()>,
) -> Result<(), rmcp::ErrorData> {
    for (index, map) in maps.iter().enumerate() {
        for &(_, offset, size) in map.sections.iter().filter(|s| s.0 == 8) {
            let result = std::fs::File::open(&map.path)
                .map(std::io::BufReader::new)
                .map_err(anyhow::Error::from)
                .and_then(|file| {
                    poi::visit(
                        file,
                        offset,
                        size,
                        selection,
                        cache.map(|cache| (cache, index)),
                        &mut visitor,
                    )
                })
                .map_err(|e| {
                    rmcp::ErrorData::internal_error(
                        format!("cannot decode POIs in {}: {e:#}", map.path.display()),
                        None,
                    )
                })?;
            if result.is_break() {
                return Ok(());
            }
        }
    }
    Ok(())
}

fn load_reverse_index(maps: &[MapFile]) -> anyhow::Result<Vec<Vec<address::StreetIndexRef>>> {
    maps.iter()
        .map(|map| {
            let mut streets = Vec::new();
            let mut file = std::io::BufReader::new(std::fs::File::open(&map.path)?);
            for &(_, offset, size) in map.sections.iter().filter(|s| s.0 == 7) {
                address::index_streets(&mut file, offset, size, &mut streets)
                    .with_context(|| format!("cannot index addresses in {}", map.path.display()))?;
            }
            Ok(streets)
        })
        .collect()
}

fn load_routes(maps: &[MapFile], profile: Option<routing::Profile>) -> anyhow::Result<Routes> {
    let mut coverage = Vec::new();
    let mut graph =
        profile.map_or_else(routing::Graphs::metadata_only, routing::Graphs::for_profile);
    for map in maps {
        let mut counts = Coverage::default();
        for &section in map.sections.iter().filter(|s| s.0 == 9) {
            routing::inspect(
                &mut std::io::BufReader::new(std::fs::File::open(&map.path)?),
                section.1,
                section.2,
                &mut graph,
                None,
            )
            .map(|(blocks, roads, restrictions)| {
                counts.routing_blocks += blocks;
                counts.routing_roads += roads;
                counts.encoded_turn_restrictions += restrictions;
            })
            .with_context(|| {
                format!(
                    "cannot decode section {} in {}",
                    section.0,
                    map.path.display()
                )
            })?;
        }
        coverage.push(counts);
    }
    graph.index_vertices();
    let road_types = |profile| {
        graph
            .get(profile)
            .unwrap()
            .types()
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .map(str::to_owned)
            .collect()
    };
    let types = RouteTypes {
        car: road_types(routing::Profile::Car),
        bicycle: road_types(routing::Profile::Bicycle),
        foot: road_types(routing::Profile::Foot),
        transit: Default::default(),
    };
    Ok(Routes { types, coverage })
}

fn load_transit(maps: &[MapFile], retain_lines: bool) -> anyhow::Result<TransitData> {
    let mut lines = Vec::new();
    let mut modes = std::collections::BTreeSet::new();
    let mut coverage = Vec::new();
    for map in maps {
        let mut counts = transit::Coverage::default();
        for &(_, offset, size) in map.sections.iter().filter(|s| s.0 == 4) {
            transit::read_section(
                &mut std::io::BufReader::new(std::fs::File::open(&map.path)?),
                offset,
                size,
                &mut counts,
                |line| {
                    if let Some(mode) = line.mode()
                        && !modes.contains(mode)
                    {
                        modes.insert(mode.to_owned());
                    }
                    if retain_lines {
                        lines.push(line);
                    }
                },
            )
            .with_context(|| format!("cannot decode transit in {}", map.path.display()))?;
        }
        coverage.push(counts);
    }
    Ok(TransitData {
        modes,
        coverage,
        lines,
    })
}

fn map_paths(inputs: impl IntoIterator<Item = PathBuf>) -> anyhow::Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for path in inputs {
        let metadata = std::fs::metadata(&path)
            .with_context(|| format!("cannot access {}", path.display()))?;
        if !metadata.is_dir() {
            paths.push(path);
            continue;
        }
        let entries = std::fs::read_dir(&path)
            .with_context(|| format!("cannot read directory {}", path.display()))?;
        let mut files = Vec::new();
        for entry in entries {
            let file = entry
                .with_context(|| format!("cannot read entry in {}", path.display()))?
                .path();
            if file
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("obf"))
                && file.is_file()
            {
                files.push(file);
            }
        }
        files.sort();
        paths.extend(files);
    }
    Ok(paths)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let mut maps = Vec::new();
    for path in map_paths(std::env::args_os().skip(1).map(PathBuf::from))? {
        let obf::Directory {
            version,
            sections,
            created_ms,
        } = (|| obf::inspect(std::io::BufReader::new(std::fs::File::open(&path)?)))()
            .with_context(|| format!("cannot inspect {}", path.display()))?;
        let info = MapInfo {
            path: path.to_string_lossy().into_owned(),
            version,
            sections: sections.iter().map(|s| s.0).collect(),
            hh_routing_sections: sections
                .iter()
                .filter(|s| s.0 == obf::HH_ROUTING_FIELD)
                .count(),
            created_at: created_ms
                .and_then(|ms| i64::try_from(ms).ok())
                .and_then(chrono::DateTime::from_timestamp_millis)
                .map(|dt| dt.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)),
            coverage: None,
        };
        maps.push(MapFile {
            path,
            sections,
            info,
        });
    }
    ensure!(
        !maps.is_empty(),
        "no map files found; usage: {} FILE_OR_DIRECTORY [FILE_OR_DIRECTORY ...]",
        env!("CARGO_BIN_NAME")
    );
    MapServer {
        poi_cache: cache::Cache::new(512 * 1024 * 1024),
        maps,
        reverse_index: OnceLock::new(),
        routing_sections: OnceLock::new(),
        transit: OnceLock::new(),
    }
    .serve(rmcp::transport::stdio())
    .await?
    .waiting()
    .await?;
    Ok(())
}
