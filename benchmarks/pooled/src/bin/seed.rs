// Build one published snapshot for objectd --init. No timed calls use this path.
use ramdb::{Config, SnapshotWriter};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().collect();
    let n = args[1].parse::<u32>()?;
    let size = args[2].parse::<usize>()?;
    let root = std::path::Path::new(&args[3]);
    let db = root.join("seed");
    let mut writer = SnapshotWriter::create(&db, 1, &Config::default())?;
    for i in 0..n {
        let mut x = i + 1;
        let mut body = String::with_capacity(size);
        for _ in 0..size {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            body.push((48 + x % 64) as u8 as char);
        }
        let data = format!(r#"{{"rev":1,"data":{{"body":{body:?},"count":0,"id":{i}}}}}"#);
        writer.put(format!("objects/v1/k{i}").as_bytes(), data.as_bytes())?;
    }
    writer.finish()?;
    let p = ramdb_archive::Archive::open(db, root.join("local"), Config::default())?.finish()?;
    assert_eq!((p.published, p.snapshot), (1, 1));
    Ok(())
}
