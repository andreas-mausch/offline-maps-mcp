#[derive(Default, serde::Deserialize, schemars::JsonSchema)]
pub struct TypeFilters {
    /// Allow only these exact OBF types. An empty list allows none.
    pub include: Option<Vec<String>>,
    /// Disallow these exact OBF types, even if included.
    #[serde(default)]
    pub exclude: Vec<String>,
}

impl TypeFilters {
    pub fn allows(&self, kind: Option<&str>) -> bool {
        let contains = |types: &[String]| kind.is_some_and(|kind| types.iter().any(|t| t == kind));
        self.include.as_deref().is_none_or(contains) && !contains(&self.exclude)
    }

    pub fn values(&self) -> impl Iterator<Item = &String> {
        self.include.iter().flatten().chain(&self.exclude)
    }
}
