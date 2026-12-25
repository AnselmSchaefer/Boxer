//! Optional sample data (`BOXER_SAMPLE=<nodes>`): a seeded network of people, companies, projects
//! and cities, for trying the console and for measuring it at any size. The same size always
//! gives the same graph. Nothing here is special to Boxer: it is loaded with plain Cypher.

use std::collections::BTreeMap;

use relate::{Connection, Value};

const FIRST: [&str; 24] = [
    "Ada", "Ben", "Chiara", "David", "Elif", "Farid", "Greta", "Hugo", "Ines", "Jonas", "Kira", "Leon", "Mina", "Nils",
    "Olga", "Paul", "Quinn", "Rosa", "Samir", "Tara", "Uwe", "Vera", "Wim", "Yuki",
];
const LAST: [&str; 20] = [
    "Adler", "Bauer", "Costa", "Demir", "Eriksen", "Fischer", "Garcia", "Haas", "Ito", "Jansen", "Keller", "Lopez", "Meyer",
    "Novak", "Okafor", "Petrov", "Quist", "Rossi", "Schmid", "Tanaka",
];
const PLACE: [&str; 12] =
    ["North", "South", "East", "West", "Old", "New", "Upper", "Lower", "Great", "Little", "Green", "White"];
const PLACE_END: [&str; 10] = ["haven", "bridge", "field", "ford", "mouth", "wood", "port", "stead", "bury", "cliff"];
const TRADE: [&str; 8] = ["Software", "Foods", "Logistics", "Energy", "Robotics", "Textiles", "Optics", "Shipping"];

mod network;
use network::Rand;

fn row(pairs: &[(&str, Value)]) -> Value {
    Value::map(pairs.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<BTreeMap<_, _>>())
}

fn text(s: String) -> Value {
    Value::String(s.as_str().into())
}

fn int(i: usize) -> Value {
    Value::Int(i as i64)
}

/// Runs `cypher` over `rows` in batches, as `$rows`.
fn batches(c: &mut Connection, cypher: &str, rows: Vec<Value>) -> relate::Result<()> {
    for chunk in rows.chunks(5_000) {
        c.query_with_params(cypher, BTreeMap::from([("rows".to_string(), Value::List(chunk.to_vec().into()))]))?;
    }
    Ok(())
}

/// Creates `nodes` nodes and their relationships.
pub fn load(c: &mut Connection, nodes: usize) -> relate::Result<()> {
    let mut r = Rand(0x9e37_79b9);
    let [cities, companies, projects, people] = network::counts(nodes);

    for label in ["Person", "Company", "Project", "City"] {
        c.query(&format!("CREATE INDEX {}_id IF NOT EXISTS FOR (n:{label}) ON (n.id)", label.to_lowercase()))?;
    }
    let make = |label: &str| format!("UNWIND $rows AS r CREATE (n:{label}) SET n = r");
    let rows = (0..cities)
        .map(|i| {
            let name = format!("{} {}{}", PLACE[r.below(12)], PLACE[r.below(12)], PLACE_END[r.below(10)]);
            row(&[("id", int(i)), ("name", text(name)), ("population", int(5_000 + r.below(900_000)))])
        })
        .collect();
    batches(c, &make("City"), rows)?;
    let rows = (0..companies)
        .map(|i| {
            let name = format!("{} {}", LAST[r.below(20)], TRADE[r.below(8)]);
            row(&[("id", int(i)), ("name", text(name)), ("founded", int(1900 + r.below(125)))])
        })
        .collect();
    batches(c, &make("Company"), rows)?;
    let rows = (0..projects).map(|i| row(&[("id", int(i)), ("name", text(format!("Project {i}")))])).collect();
    batches(c, &make("Project"), rows)?;
    let rows = (0..people)
        .map(|i| {
            let name = format!("{} {}", FIRST[r.below(24)], LAST[r.below(20)]);
            row(&[("id", int(i)), ("name", text(name)), ("age", int(18 + r.below(60)))])
        })
        .collect();
    batches(c, &make("Person"), rows)?;

    let link = |s: usize, t: usize, since: usize| row(&[("s", int(s)), ("t", int(t)), ("since", int(since))]);
    let [knows, works, on, lives, located] = network::links(nodes, r, link);
    for (from, kind, to, rows) in [
        ("Person", "KNOWS", "Person", knows),
        ("Person", "WORKS_AT", "Company", works),
        ("Person", "WORKS_ON", "Project", on),
        ("Person", "LIVES_IN", "City", lives),
        ("Company", "LOCATED_IN", "City", located),
    ] {
        let q = format!("UNWIND $rows AS r MATCH (a:{from} {{id: r.s}}), (b:{to} {{id: r.t}}) CREATE (a)-[:{kind} {{since: r.since}}]->(b)");
        batches(c, &q, rows)?;
    }
    Ok(())
}
