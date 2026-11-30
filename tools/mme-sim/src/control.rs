//! Local operator input. Protocol associations can only observe snapshots.
use crate::state::{Result as StateResult, State};
use mme::{DisplayPeriod, Reading};
use std::{
    fmt::Write as _,
    io::{self, BufRead, Read, Write},
    sync::Mutex,
};

const MAX_LINE: usize = 128;
pub const HELP: &str = "Local commands:
  advance DELTA_DWH [COUNT]  add deci-Wh per quarter-hour, 1..70080 times
  display PERIOD [AGE]       day/week/month/year, newest = 1
  clear-display CONFIRM UTC  clear all display periods at the reviewed meter time
  show                       list up to 96 recent observations
  usage FIRST LAST           consumption between two retained UTC seconds
  help                       show these commands";
const COMMANDS: &str = "expected advance DELTA_DWH [COUNT], display PERIOD [AGE], clear-display CONFIRM UTC, show, or usage FIRST LAST";

fn command(line: &str, state: &Mutex<State>) -> StateResult<String> {
    let mut words = line.split_ascii_whitespace();
    let mut state = state.lock().map_err(|_| "meter lock poisoned")?;
    match (words.next(), words.next(), words.next(), words.next()) {
        (Some("help"), None, None, None) => Ok(format!("{HELP}\n")),
        (Some("advance"), Some(delta), count, None) => {
            let delta = delta
                .parse::<u32>()
                .map_err(|_| "expected an unsigned deci-Wh increment")?;
            let count = count
                .unwrap_or("1")
                .parse()
                .map_err(|_| "expected a quarter-hour count")?;
            let Reading { utc, import_dwh } = state.advance(delta, count)?;
            Ok(format!("READING utc={utc} import_dwh={import_dwh}\n"))
        }
        (Some("display"), Some(unit), age, None) => {
            let period = match unit {
                "day" => DisplayPeriod::Day,
                "week" => DisplayPeriod::Week,
                "month" => DisplayPeriod::Month,
                "year" => DisplayPeriod::Year,
                _ => return Err("expected day, week, month or year".into()),
            };
            let age = age
                .unwrap_or("1")
                .parse()
                .map_err(|_| "expected a positive display age")?;
            let detail = match state.display(period, age)? {
                Some((start, end, value)) => format!("start={start} end={end} dwh={value}"),
                None => "unavailable".into(),
            };
            Ok(format!("DISPLAY period={unit} age={age} {detail}\n"))
        }
        (Some("clear-display"), Some("CONFIRM"), Some(at), None) => {
            let at = at.parse()?;
            state.clear_display(at)?;
            Ok(format!("DISPLAY cleared utc={at}\n"))
        }
        (Some("usage"), Some(first), Some(last), None) => {
            let first = first.parse().map_err(|_| "expected UTC seconds")?;
            let last = last.parse().map_err(|_| "expected UTC seconds")?;
            let usage = state
                .meter
                .usage(first, last)
                .ok_or("endpoints unavailable or reversed")?;
            Ok(format!("USAGE dwh={usage}\n"))
        }
        (Some("show"), None, None, None) => {
            let mut output = String::new();
            for Reading { utc, import_dwh } in state.meter.readings() {
                writeln!(output, "READING utc={utc} import_dwh={import_dwh}").unwrap();
            }
            output.push_str("END\n");
            Ok(output)
        }
        _ => Err(COMMANDS.into()),
    }
}

pub(super) fn run(
    mut input: impl BufRead,
    mut output: impl Write,
    state: &Mutex<State>,
) -> io::Result<()> {
    let mut line = Vec::with_capacity(MAX_LINE + 1);
    loop {
        line.clear();
        if (&mut input)
            .take(MAX_LINE as u64 + 1)
            .read_until(b'\n', &mut line)?
            == 0
        {
            return Ok(());
        }
        let result = if line.len() > MAX_LINE {
            if line.last() != Some(&b'\n') {
                input.skip_until(b'\n')?;
            }
            Err("command exceeds 128 bytes".into())
        } else {
            std::str::from_utf8(&line)
                .map_err(|_| COMMANDS.into())
                .and_then(|s| command(s, state))
        };
        match result {
            Ok(reply) => output.write_all(reply.as_bytes())?,
            Err(error) => writeln!(output, "ERROR {error}")?,
        }
        output.flush()?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smgw_lmn::simulator::History;

    #[test]
    fn overlong_and_malformed_input_leave_the_next_command_intact() {
        let meter = Mutex::new(State::open(History::Opening, None).unwrap());
        let mut commands = vec![b' '; 1000];
        commands.extend_from_slice(
            b"advance 77\nadvance -1\nadvance 1 extra\n\xff\nadvance 30\nusage 0 900\n",
        );
        let mut out = Vec::new();
        run(&commands[..], &mut out, &meter).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().filter(|l| l.starts_with("ERROR ")).count(), 4);
        assert!(text.ends_with("READING utc=900 import_dwh=12370\nUSAGE dwh=30\n"));
        assert!(command("clear-display 900", &meter).is_err());
        assert_eq!(
            command("clear-display CONFIRM 900", &meter).unwrap(),
            "DISPLAY cleared utc=900\n"
        );
        assert_eq!(meter.into_inner().unwrap().meter.readings().count(), 2);
    }
}
