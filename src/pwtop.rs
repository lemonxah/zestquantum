#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: u32,
    pub running: bool,
    pub quantum: u32,
    pub rate: u32,
    pub load: f32,
    pub errors: u64,
    pub name: String,
    pub follower: bool,
}

pub fn is_header(line: &str) -> bool {
    line.starts_with("S ") && line.contains("QUANT") && line.contains("ERR")
}

fn take_field(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    let end = line.find(char::is_whitespace)?;
    Some((&line[..end], &line[end..]))
}

pub fn parse_row(line: &str) -> Option<Row> {
    let mut rest = line;
    let mut fields = [""; 9];
    for field in &mut fields {
        let (value, tail) = take_field(rest)?;
        *field = value;
        rest = tail;
    }
    let id = fields[1].parse().ok()?;
    let after_format = rest.get(18..)?;
    let trimmed = after_format.trim_start();
    let marked = trimmed
        .strip_prefix("+ ")
        .or_else(|| trimmed.strip_prefix("= "));
    let (follower, name) = match marked {
        Some(name) => (true, name),
        None => (false, trimmed),
    };
    Some(Row {
        id,
        running: fields[0] == "R",
        quantum: fields[2].parse().unwrap_or(0),
        rate: fields[3].parse().unwrap_or(0),
        load: fields[7].parse().unwrap_or(0.0),
        errors: fields[8].parse().unwrap_or(0),
        name: name.trim_end().to_string(),
        follower,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_driver_and_follower_rows() {
        let driver = parse_row(
            "R  267     32  48000  45.2us   0.3us  0.07  0.00  200    S16LE 1 48000 alsa_input.usb-Mic",
        )
        .unwrap();
        assert_eq!((driver.id, driver.quantum, driver.rate), (267, 32, 48000));
        assert_eq!(driver.errors, 200);
        assert_eq!(driver.name, "alsa_input.usb-Mic");
        assert!(!driver.follower && driver.running);

        let app = parse_row(
            "R  406    236  44100   5.6us   1.9us  0.01  0.00    0    S16LE 2 44100  + World of Warcraft",
        )
        .unwrap();
        assert_eq!(app.name, "World of Warcraft");
        assert!(app.follower);

        let asynchronous = parse_row(
            "R   63   4800  48000  16.1us   2.7us  0.00  0.00    0    S16LE 2 48000  = player",
        )
        .unwrap();
        assert_eq!(asynchronous.name, "player");
        assert!(asynchronous.follower);
    }

    #[test]
    fn reads_rows_without_format_or_timing() {
        let row = parse_row(
            "S   38      0      0    ---     ---   ---   ---     0                  Freewheel-Driver",
        )
        .unwrap();
        assert_eq!(row.name, "Freewheel-Driver");
        assert!(!row.running);
        assert!(is_header(
            "S   ID  QUANT   RATE    WAIT    BUSY   W/Q   B/Q  ERR FORMAT           NAME "
        ));
        assert!(parse_row("garbage").is_none());
    }
}
