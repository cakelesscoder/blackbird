//! Dev tool: a virtual MIDI controller. Creates a virtual output port and sends
//! whatever hex triplets are appended to the given file ("90 0b 7f" per line).
//! cargo run --example midi_send -- <port name> <command file>
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::time::Duration;

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<()> {
    use midir::os::unix::VirtualOutput;
    let name = std::env::args().nth(1).unwrap_or_else(|| "DDJ-FLX4 Virtual".into());
    let path = std::env::args().nth(2).expect("command file");
    let out = midir::MidiOutput::new("blackbird-test")?;
    let mut conn = out.create_virtual(&name).map_err(|e| anyhow::anyhow!("{e}"))?;
    eprintln!("virtual port '{name}' ready");
    let mut f = std::fs::File::open(&path)?;
    let mut pos = 0u64;
    loop {
        f.seek(SeekFrom::Start(pos))?;
        let mut r = BufReader::new(&f);
        let mut line = String::new();
        while r.read_line(&mut line)? > 0 {
            pos += line.len() as u64;
            let bytes: Vec<u8> = line.split_whitespace().filter_map(|h| u8::from_str_radix(h, 16).ok()).collect();
            if bytes.len() == 3 {
                conn.send(&bytes)?;
                eprintln!("sent {:02x?}", bytes);
            } else if line.trim() == "quit" {
                return Ok(());
            }
            line.clear();
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[cfg(not(target_os = "linux"))]
fn main() {}
