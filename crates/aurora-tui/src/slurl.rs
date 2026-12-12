//! Second Life locations typed or pasted by the user: `secondlife://Region/x/y/z`,
//! `secondlife:///app/teleport/Region/x/y/z`, `https://maps.secondlife.com/secondlife/Region/x/y/z`,
//! or a bare `Region/x/y/z` / `Region`. Coordinates default to the region's
//! centre, as the map does.

pub(crate) use crate::chat_log::links::place_link;

#[derive(Debug, Clone, PartialEq)]
pub struct Slurl {
    pub region: String,
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => match std::str::from_utf8(&bytes[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
            {
                Some(b) => {
                    out.push(b);
                    i += 3;
                    continue;
                }
                None => out.push(b'%'),
            },
            b'+' => out.push(b' '),
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn parse(input: &str) -> Option<Slurl> {
    let s = input.trim();
    let lower = s.to_ascii_lowercase();
    let rest = if let Some(i) = lower.find("/app/teleport/") {
        &s[i + "/app/teleport/".len()..]
    } else if let Some(i) = lower.find("/secondlife/") {
        &s[i + "/secondlife/".len()..]
    } else if lower.starts_with("secondlife://") {
        &s["secondlife://".len()..]
    } else if lower.contains("://") {
        return None;
    } else {
        s
    };
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let mut parts = rest.split('/').filter(|p| !p.is_empty());
    let region = decode(parts.next()?).trim().to_owned();
    if region.is_empty() {
        return None;
    }
    let mut coord = |default: f32, max: f32| -> f32 {
        parts
            .next()
            .and_then(|p| p.parse::<f32>().ok())
            .filter(|v| v.is_finite())
            .map_or(default, |v| v.clamp(0.0, max))
    };
    let x = coord(128.0, 256.0);
    let y = coord(128.0, 256.0);
    let z = coord(0.0, 8192.0);
    Some(Slurl { region, x, y, z })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tui_slurl_forms() {
        let want = Slurl {
            region: "Da Boom".into(),
            x: 10.0,
            y: 20.0,
            z: 30.0,
        };
        for s in [
            "secondlife://Da%20Boom/10/20/30",
            "secondlife:///app/teleport/Da%20Boom/10/20/30",
            "https://maps.secondlife.com/secondlife/Da+Boom/10/20/30",
            "Da Boom/10/20/30",
        ] {
            assert_eq!(parse(s).as_ref(), Some(&want), "{s}");
        }
        assert_eq!(parse("Ahern").map(|s| (s.x, s.y)), Some((128.0, 128.0)));
        assert_eq!(parse("http://example.com/x"), None);
        assert_eq!(parse(""), None);
        assert_eq!(parse("A/999/-5/1").map(|s| (s.x, s.y)), Some((256.0, 0.0)));
    }
}
