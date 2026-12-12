//! Prints which fonts fontdb finds and what a titlebar query resolves to.

fn main() {
    let mut database = fontdb::Database::new();
    database.load_system_fonts();
    for directory in [
        "/usr/share/fonts",
        "/usr/local/share/fonts",
        "/usr/share/X11/fonts",
    ] {
        database.load_fonts_dir(directory);
    }
    println!("faces: {}", database.len());
    let query = fontdb::Query {
        families: &[
            fontdb::Family::Name("sans-serif"),
            fontdb::Family::SansSerif,
        ],
        weight: fontdb::Weight(700),
        ..fontdb::Query::default()
    };
    println!("query: {:?}", database.query(&query));
    for face in database.faces().take(10) {
        println!(
            "face: {:?} {:?} {:?}",
            face.families, face.weight, face.style
        );
    }
}
