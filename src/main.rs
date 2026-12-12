mod obf;

fn main() -> anyhow::Result<()> {
    for path in std::env::args_os().skip(1) {
        println!(
            "{:#?}",
            obf::inspect(std::io::BufReader::new(std::fs::File::open(path)?))?
        );
    }
    Ok(())
}
