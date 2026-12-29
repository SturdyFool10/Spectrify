//! Prints the sound devices this computer can record.
fn main() {
    for s in audio::list_sources() {
        println!("{:<60} input={} output={}", s.name, s.input, s.output);
    }
}
