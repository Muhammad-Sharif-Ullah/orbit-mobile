//! Asks a Wayland desktop whether it can blur what is behind a window. GPUI uses the same two
//! ways to blur, but does not say whether the desktop has either.
//!
//! The protocol is small enough to speak here: messages of 32-bit words in the machine's byte
//! order, `object, size << 16 | opcode, arguments…`.

use std::io::{self, Read, Write};

const DISPLAY: u32 = 1;
const REGISTRY: u32 = 2;
const FIRST_SYNC: u32 = 3;
const EFFECTS: u32 = 4;
const SECOND_SYNC: u32 = 5;

const EXT: &str = "ext_background_effect_manager_v1";
const KDE: &str = "org_kde_kwin_blur_manager";
/// `capability.blur` of [`EXT`].
const CAN_BLUR: u32 = 1;
/// Far more than any desktop announces; a peer that never finishes is given up on.
const MOST: usize = 4096;

/// Whether the desktop at the other end of `s` blurs. Set a read timeout on the socket.
pub fn can_blur(s: &mut (impl Read + Write)) -> io::Result<bool> {
    send(s, DISPLAY, 1, &[REGISTRY])?;
    send(s, DISPLAY, 0, &[FIRST_SYNC])?;
    let (mut ext, mut kde) = (None, false);
    for _ in 0..MOST {
        let (object, opcode, args) = receive(s)?;
        match (object, opcode) {
            (REGISTRY, 0) => {
                let Some((name, interface)) = global(&args) else { return Err(io::ErrorKind::InvalidData.into()) };
                kde |= interface == KDE;
                if interface == EXT {
                    ext = Some(name);
                }
            }
            (FIRST_SYNC, 0) => {
                // GPUI prefers the newer protocol when both are there.
                let Some(name) = ext else { return Ok(kde) };
                let mut bind = vec![name, EXT.len() as u32 + 1];
                bind.extend(words(EXT));
                bind.extend([1, EFFECTS]);
                send(s, REGISTRY, 0, &bind)?;
                send(s, DISPLAY, 0, &[SECOND_SYNC])?;
            }
            (EFFECTS, 0) => return Ok(args.first().is_some_and(|flags| flags & CAN_BLUR != 0)),
            (SECOND_SYNC, 0) => return Ok(false),
            (DISPLAY, 0) => return Err(io::Error::other("the desktop refused the question")),
            _ => {}
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

/// Text as the protocol sends it: ended by a zero byte, filled up to whole words.
fn words(text: &str) -> Vec<u32> {
    let mut bytes = text.as_bytes().to_vec();
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    to_words(&bytes)
}

fn to_words(bytes: &[u8]) -> Vec<u32> {
    bytes.as_chunks::<4>().0.iter().map(|b| u32::from_ne_bytes(*b)).collect()
}

fn send(s: &mut impl Write, object: u32, opcode: u32, args: &[u32]) -> io::Result<()> {
    let size = (args.len() as u32 + 2) * 4;
    let all: Vec<u8> = [object, size << 16 | opcode].iter().chain(args).flat_map(|w| w.to_ne_bytes()).collect();
    s.write_all(&all)
}

fn receive(s: &mut impl Read) -> io::Result<(u32, u32, Vec<u32>)> {
    let mut head = [0; 8];
    s.read_exact(&mut head)?;
    let head = to_words(&head);
    let (object, size, opcode) = (head[0], (head[1] >> 16) as usize, head[1] & 0xffff);
    if size < 8 || size % 4 != 0 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut args = vec![0; size - 8];
    s.read_exact(&mut args)?;
    Ok((object, opcode, to_words(&args)))
}

/// `name, interface, version` of something the desktop offers.
fn global(args: &[u32]) -> Option<(u32, String)> {
    let (name, len) = (*args.first()?, *args.get(1)? as usize);
    let bytes: Vec<u8> = args.get(2..)?.iter().flat_map(|w| w.to_ne_bytes()).collect();
    let text = bytes.get(..len.checked_sub(1)?)?;
    Some((name, String::from_utf8_lossy(text).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A desktop whose answers are written down beforehand.
    #[derive(Default)]
    struct Desktop {
        answers: io::Cursor<Vec<u8>>,
        asked: Vec<u8>,
    }

    impl Desktop {
        fn says(mut self, object: u32, opcode: u32, args: &[u32]) -> Self {
            let _ = send(self.answers.get_mut(), object, opcode, args);
            self
        }
        fn offers(self, name: u32, interface: &str) -> Self {
            let mut args = vec![name, interface.len() as u32 + 1];
            args.extend(words(interface));
            args.push(1);
            self.says(REGISTRY, 0, &args)
        }
    }

    impl Read for Desktop {
        fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
            self.answers.read(b)
        }
    }

    impl Write for Desktop {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            self.asked.write(b)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_desktop_without_either_protocol_does_not_blur() {
        let mut d = Desktop::default().offers(1, "wl_compositor").offers(2, "xdg_wm_base").says(FIRST_SYNC, 0, &[0]);
        assert!(!can_blur(&mut d).expect("answered"));
    }

    #[test]
    fn older_kde_blurs() {
        let mut d = Desktop::default().offers(1, "wl_compositor").offers(7, KDE).says(FIRST_SYNC, 0, &[0]);
        assert!(can_blur(&mut d).expect("answered"));
    }

    #[test]
    fn the_newer_protocol_is_asked_whether_it_blurs() {
        for (flags, blurs) in [(CAN_BLUR, true), (0, false)] {
            let mut d = Desktop::default().offers(9, EXT).says(FIRST_SYNC, 0, &[0]).says(EFFECTS, 0, &[flags]);
            assert_eq!(can_blur(&mut d).expect("answered"), blurs);
            // bind(9, "ext_background_effect_manager_v1", 1, 4)
            let asked = to_words(&d.asked);
            assert_eq!(asked[6..9], [REGISTRY, 60 << 16, 9]);
            assert_eq!(asked[asked.len() - 5..asked.len() - 3], [1, EFFECTS]);
        }
    }

    #[test]
    fn a_broken_or_silent_desktop_is_an_error_not_a_hang() {
        assert!(can_blur(&mut Desktop::default()).is_err());
        assert!(can_blur(&mut Desktop::default().says(DISPLAY, 0, &[1, 1, 1, 0])).is_err());
        let mut d = Desktop::default();
        d.answers.get_mut().extend([0xff; 64]);
        assert!(can_blur(&mut d).is_err());
        assert!(can_blur(&mut Desktop::default().says(REGISTRY, 0, &[1, 4000, 0])).is_err());
    }
}
