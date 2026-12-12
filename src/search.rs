use std::collections::HashMap;

/// In-memory substring index over decoded OBF records.
pub struct TextIndex {
    labels: Vec<String>,
    postings: HashMap<[u8; 3], Vec<usize>>,
}

impl TextIndex {
    pub fn new(labels: impl Iterator<Item = String>) -> Self {
        let mut index = Self {
            labels: Vec::new(),
            postings: HashMap::new(),
        };
        for label in labels {
            let id = index.labels.len();
            let label = label.to_lowercase();
            for gram in label.as_bytes().windows(3) {
                let posting = index
                    .postings
                    .entry([gram[0], gram[1], gram[2]])
                    .or_default();
                if posting.last() != Some(&id) {
                    posting.push(id);
                }
            }
            index.labels.push(label);
        }
        index
    }

    pub fn find<'a>(&'a self, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
        let shortest = needle
            .as_bytes()
            .windows(3)
            .map(|gram| self.postings.get(gram).map_or(&[][..], Vec::as_slice))
            .min_by_key(|ids| ids.len());
        let len = shortest.map_or(self.labels.len(), <[usize]>::len);
        (0..len)
            .map(move |i| shortest.map_or(i, |ids| ids[i]))
            .filter(move |&i| self.labels[i].contains(needle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_substring_matches_and_record_order() {
        let labels = ["Straße 12", "Straße 1", "aaa", "aaaa", "München"];
        let index = TextIndex::new(labels.into_iter().map(str::to_owned));
        for needle in ["straße 1", "aaa", "aa", "ün", "chenm", "missing"] {
            let expected: Vec<_> = labels
                .iter()
                .enumerate()
                .filter_map(|(i, label)| label.to_lowercase().contains(needle).then_some(i))
                .collect();
            assert_eq!(index.find(needle).collect::<Vec<_>>(), expected);
        }
    }
}
