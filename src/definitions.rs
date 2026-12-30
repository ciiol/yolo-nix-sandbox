use std::collections::BTreeMap;

use serde::de::{Deserialize, DeserializeOwned, Deserializer, Error};

/// An entry of a table, or the `false` that disables it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrFalse<E> {
    Entry(E),
    False,
}

impl<'de, E: DeserializeOwned> Deserialize<'de> for OrFalse<E> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match toml::Value::deserialize(deserializer)? {
            toml::Value::Boolean(false) => Ok(Self::False),
            value => E::deserialize(value)
                .map(Self::Entry)
                .map_err(D::Error::custom),
        }
    }
}

#[derive(Debug)]
pub struct Definition<E> {
    pub entry: E,
    /// How error messages refer to the definition.
    pub name: String,
}

/// The definitions of a table, from the lowest priority to the highest.
pub type Definitions<K, E> = Vec<(K, Definition<OrFalse<E>>)>;

/// The last definition of each key, without the keys where it is `false`.
pub fn resolve<K: Ord, E>(
    definitions: impl IntoIterator<Item = (K, Definition<OrFalse<E>>)>,
) -> BTreeMap<K, Definition<E>> {
    let last: BTreeMap<_, _> = definitions.into_iter().collect();
    last.into_iter()
        .filter_map(|(key, Definition { entry, name })| match entry {
            OrFalse::Entry(entry) => Some((key, Definition { entry, name })),
            OrFalse::False => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::OrFalse::{Entry, False};
    use super::*;

    #[test]
    fn value_is_an_entry_or_false() {
        let parse = |value: &str| {
            toml::from_str::<BTreeMap<String, OrFalse<String>>>(&format!("x = {value}"))
                .map(|mut table| table.remove("x").unwrap())
        };
        assert_eq!(parse("\"text\"").unwrap(), Entry("text".into()));
        assert_eq!(parse("false").unwrap(), False);
        assert!(parse("true").is_err());
    }

    /// The name of the definition that is left when each of `entries` defines
    /// the same key. Each one is named after its position.
    fn resolved(entries: &[OrFalse<()>]) -> Option<String> {
        let definitions = entries.iter().enumerate().map(|(index, entry)| {
            let entry = entry.clone();
            let name = index.to_string();
            ("key", Definition { entry, name })
        });
        resolve(definitions)
            .remove("key")
            .map(|definition| definition.name)
    }

    #[test]
    fn last_definition_of_a_key_wins() {
        assert_eq!(resolved(&[Entry(()), Entry(())]).as_deref(), Some("1"));
    }

    #[test]
    fn disabled_entry_is_dropped_unless_a_later_definition_enables_it() {
        assert_eq!(resolved(&[Entry(()), False]), None);
        assert_eq!(
            resolved(&[Entry(()), False, Entry(())]).as_deref(),
            Some("2")
        );
    }
}
