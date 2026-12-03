fn main() {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    match ha_code_intel::execute_raw(&raw) {
        Ok(out) => println!("{out}"),
        Err(err) => {
            eprintln!("{err}");
            std::process::exit(2);
        }
    }
}
