use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};
use windows::Win32::Security::Cryptography::{
    CRYPT_STRING, CRYPT_STRING_BASE64, CRYPT_STRING_NOCRLF, CryptBinaryToStringA,
    CryptStringToBinaryA,
};
use windows::core::PSTR;

const PORT: u16 = 15555;
const TIMEOUT: Duration = Duration::from_secs(3);
const QUERY_INTERVAL: Duration = Duration::from_secs(1);
const STANDBY_ON: &str = "SETSTANDBY ON";
const STANDBY_OFF: &str = "SETSTANDBY OFF";
const WAKE_RESEND: Duration = Duration::from_secs(2);
const WAKE_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Playback {
    Unknown,
    Active,
    Quiet,
    Standby,
    /// On its Bluetooth input the Mu-so refuses GETVIEWSTATE ("Command not
    /// allowed in current system configuration"), so it cannot say whether
    /// anything plays. Only the sending device knows.
    Bluetooth,
}

pub(super) struct MuSo {
    socket: TcpStream,
    replies: Replies,
    id: u32,
    opened: Instant,
    query_at: Instant,
}

impl MuSo {
    pub(super) fn connect(ip: Ipv4Addr) -> io::Result<Self> {
        let address = SocketAddr::from((ip, PORT));
        let socket = TcpStream::connect_timeout(&address, Duration::from_secs(1))?;
        socket.set_nonblocking(true)?;
        let now = Instant::now();
        let mut speaker = Self {
            socket,
            replies: Replies::default(),
            id: 1,
            opened: now,
            query_at: now,
        };
        speaker.socket.write_all(
            command_xml(
                "RequestAPIVersion",
                speaker.id,
                "<map><item><name>module</name><string>NAIM</string></item>\
             <item><name>version</name><string>1</string></item></map>",
            )
            .as_bytes(),
        )?;
        speaker.tunnel("PRODUCT")?;
        speaker.tunnel("SETUNSOLICITED ON")?;
        Ok(speaker)
    }

    /// Takes the speaker out of standby. Its OK reply went missing in 2 of
    /// 4 live tries on 19 Dec 2026 although it woke, so a status of OFF also
    /// counts, and the command is resent until one arrives.
    pub(super) fn wake(ip: Ipv4Addr) -> io::Result<()> {
        let mut speaker = Self::connect(ip)?;
        let start = Instant::now();
        let mut sent: Option<Instant> = None;
        loop {
            let now = Instant::now();
            speaker.read(now)?;
            if speaker.replies.standby_accepted || speaker.replies.standby == Some(false) {
                return Ok(());
            }
            if now.saturating_duration_since(start) >= WAKE_TIMEOUT {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "Mu-so did not answer the wake",
                ));
            }
            if sent.is_none_or(|at| now.saturating_duration_since(at) >= WAKE_RESEND) {
                speaker.tunnel(STANDBY_OFF)?;
                speaker.tunnel("GETSTANDBYSTATUS")?;
                sent = Some(now);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn read(&mut self, now: Instant) -> io::Result<bool> {
        let mut busy = false;
        let mut buffer = [0_u8; 4096];
        for _ in 0..4 {
            match self.socket.read(&mut buffer) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(count) => busy |= self.replies.receive(&buffer[..count], now)?,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
        }
        Ok(busy)
    }

    pub(super) fn playback(&mut self, now: Instant) -> io::Result<Playback> {
        let busy = self.read(now)?;
        let playback = self.replies.playback(now);
        if playback == Playback::Unknown
            && now.saturating_duration_since(self.replies.last_status.unwrap_or(self.opened))
                >= TIMEOUT
        {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Mu-so status unavailable",
            ));
        }
        if now >= self.query_at {
            self.query_at = now + QUERY_INTERVAL;
            self.tunnel("GETSTANDBYSTATUS")?;
            self.tunnel("GETINPUT")?;
            if self.replies.bluetooth == Some(true) {
                self.tunnel("BTSTATUS")?;
            } else {
                self.tunnel("GETVIEWSTATE")?;
            }
        }
        Ok(if busy && playback == Playback::Quiet {
            Playback::Active
        } else {
            playback
        })
    }

    pub(super) fn standby(&mut self) -> io::Result<()> {
        self.tunnel(STANDBY_ON)?;
        self.query_at = Instant::now();
        Ok(())
    }

    fn tunnel(&mut self, command: &str) -> io::Result<()> {
        self.id += 1;
        self.socket
            .write_all(tunnel_xml(command, self.id)?.as_bytes())
    }
}

fn tunnel_xml(command: &str, id: u32) -> io::Result<String> {
    let message = format!("*NVM {command}\r");
    let mut encoded = [0_u8; 128];
    let mut len = encoded.len() as u32;
    // Crypt32 reports the size of the written text without the trailing NUL.
    unsafe {
        CryptBinaryToStringA(
            message.as_bytes(),
            CRYPT_STRING(CRYPT_STRING_BASE64.0 | CRYPT_STRING_NOCRLF),
            PSTR(encoded.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    let data = std::str::from_utf8(&encoded[..len as usize]).map_err(io::Error::other)?;
    Ok(command_xml(
        "TunnelToHost",
        id,
        &format!("<map><item><name>data</name><base64>{data}\n</base64></item></map>"),
    ))
}

fn command_xml(name: &str, id: u32, payload: &str) -> String {
    format!("<command><name>{name}</name><id>{id}</id>{payload}</command>")
}

#[derive(Default)]
struct Replies {
    xml: Vec<u8>,
    text: Vec<u8>,
    identified: bool,
    standby: Option<bool>,
    last_status: Option<Instant>,
    quiet: bool,
    last_view: Option<Instant>,
    bluetooth: Option<bool>,
    last_input: Option<Instant>,
    bt_quiet: bool,
    last_bt: Option<Instant>,
    standby_accepted: bool,
}

impl Replies {
    fn playback(&self, now: Instant) -> Playback {
        let fresh =
            |at: Option<Instant>| at.is_some_and(|at| now.saturating_duration_since(at) < TIMEOUT);
        if !self.identified || !fresh(self.last_status) {
            return Playback::Unknown;
        }
        if self.standby == Some(true) {
            return Playback::Standby;
        }
        if self.bluetooth == Some(true) && fresh(self.last_input) {
            return match (fresh(self.last_bt), self.bt_quiet) {
                (false, _) => Playback::Bluetooth,
                (true, true) => Playback::Quiet,
                (true, false) => Playback::Active,
            };
        }
        if !fresh(self.last_view) {
            return Playback::Unknown;
        }
        if self.quiet {
            Playback::Quiet
        } else {
            Playback::Active
        }
    }

    fn receive(&mut self, bytes: &[u8], now: Instant) -> io::Result<bool> {
        const OPEN: &[u8] = b"<base64>";
        const CLOSE: &[u8] = b"</base64>";
        self.xml.extend_from_slice(bytes);
        let mut busy = false;
        while let Some(open) = find(&self.xml, OPEN) {
            let start = open + OPEN.len();
            let Some(end) = find(&self.xml[start..], CLOSE).map(|offset| start + offset) else {
                break;
            };
            let encoded = &self.xml[start..end];
            let mut data = vec![0_u8; encoded.len()];
            let mut len = data.len() as u32;
            // The input and output buffers stay live for this synchronous decode.
            unsafe {
                CryptStringToBinaryA(
                    encoded,
                    CRYPT_STRING_BASE64,
                    Some(data.as_mut_ptr()),
                    &mut len,
                    None,
                    None,
                )?;
            }
            self.xml.drain(..end + CLOSE.len());
            self.text.extend_from_slice(&data[..len as usize]);
            while let Some(end) = find(&self.text, b"\r\n") {
                let line: Vec<u8> = self.text.drain(..end + 2).collect();
                busy |= self.status(&String::from_utf8_lossy(&line), now)?;
            }
        }
        if find(&self.xml, OPEN).is_none() {
            self.xml
                .drain(..self.xml.len().saturating_sub(OPEN.len() - 1));
        }
        if self.xml.len() > 64 * 1024 || self.text.len() > 64 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "oversized Mu-so reply",
            ));
        }
        Ok(busy)
    }

    fn status(&mut self, line: &str, now: Instant) -> io::Result<bool> {
        let mut words = line.split_ascii_whitespace();
        if words.next() != Some("#NVM") {
            return Ok(false);
        }
        match words.next() {
            Some("PRODUCT") => {
                self.identified = words.next() == Some("MUSO");
                if !self.identified {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "device is not a first-generation Mu-so",
                    ));
                }
            }
            Some("GETSTANDBYSTATUS") => {
                self.standby = match words.next() {
                    Some("ON") => Some(true),
                    Some("OFF") => Some(false),
                    _ => None,
                };
                self.last_status = self.standby.map(|_| now);
            }
            Some("GETVIEWSTATE") => {
                let state = words.next();
                let phase = words.next();
                let source = words.nth(4);
                self.quiet = matches!(
                    source,
                    Some(
                        "BLUETOOTH"
                            | "BT"
                            | "AIRPLAY"
                            | "IRADIO"
                            | "UPNP"
                            | "USB"
                            | "SPOTIFY"
                            | "TIDAL"
                            | "MULTIROOM"
                    )
                ) && (matches!(state, Some("STOP" | "STOPPED" | "IDLE" | "PAUSED"))
                    || matches!(phase, Some("PAUSE" | "PAUSED")));
                self.last_view = Some(now);
                return Ok(!self.quiet);
            }
            // GETINPUT answers a query; PREAMP arrives unsolicited when the
            // input changes and carries it as its fourth field.
            Some(kind @ ("GETINPUT" | "PREAMP")) => {
                let input = if kind == "PREAMP" {
                    words.nth(3)
                } else {
                    words.next()
                };
                if let Some(input) = input {
                    self.bluetooth = Some(matches!(input, "BLUETOOTH" | "BT"));
                    self.last_input = Some(now);
                }
            }
            // "BTSTATUS READY CON PLAYING AAC OPEN": the link is PAIR when no
            // sender is connected, and the play state covers any sender.
            Some("BTSTATUS") => {
                let link = words.nth(1);
                let play = words.next();
                self.bt_quiet =
                    link != Some("CON") || matches!(play, Some("STOPPED" | "PAUSED" | "IDLE"));
                self.last_bt = Some(now);
                return Ok(!self.bt_quiet);
            }
            Some("SETSTANDBY") => {
                if words.next() != Some("OK") {
                    return Err(io::Error::other("Mu-so refused a standby change"));
                }
                self.standby_accepted = true;
            }
            _ => {}
        }
        Ok(false)
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|part| part == needle)
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
