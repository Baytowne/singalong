use singalong_core::enumerate_devices;

fn main() {
    match enumerate_devices() {
        Ok(inv) => {
            println!("Microphones ({}):", inv.inputs.len());
            for d in &inv.inputs {
                let def = if d.is_default { " [default]" } else { "" };
                let bt = if d.likely_bluetooth { " [bluetooth]" } else { "" };
                println!("  - {} ({} Hz, {} ch){}{}", d.name, d.sample_rate, d.channels, def, bt);
            }
            println!("\nHeadphones / Outputs ({}):", inv.outputs.len());
            for d in &inv.outputs {
                let def = if d.is_default { " [default]" } else { "" };
                let bt = if d.likely_bluetooth { " [bluetooth]" } else { "" };
                let spk = if d.likely_speakers { " [speakers]" } else { "" };
                println!(
                    "  - {} ({} Hz, {} ch){}{}{}",
                    d.name, d.sample_rate, d.channels, def, bt, spk
                );
            }
        }
        Err(err) => {
            eprintln!("error listing audio devices: {err}");
            std::process::exit(1);
        }
    }
}
