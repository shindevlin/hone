//! Raw HCI LE scanning (Linux). No D-Bus, no C library: one socket, a few kernel structs.
//!
//! Opens hciN on HCI_CHANNEL_RAW, asks the controller for a passive LE scan (ignored if BlueZ
//! is already scanning: the socket still gets a copy of every advertising report), and hands
//! each manufacturer-data AD structure to a callback. Needs CAP_NET_RAW + CAP_NET_ADMIN, and
//! the adapter powered (bluetoothctl power on).

use std::io;

const AF_BLUETOOTH: libc::c_int = 31;
const BTPROTO_HCI: libc::c_int = 1;
const SOL_HCI: libc::c_int = 0;
const HCI_FILTER: libc::c_int = 2;
const HCI_CHANNEL_RAW: u16 = 0;
const HCI_COMMAND_PKT: u8 = 0x01;
const HCI_EVENT_PKT: u8 = 0x04;
const EVT_CMD_COMPLETE: u8 = 0x0E;
const EVT_CMD_STATUS: u8 = 0x0F;
const EVT_LE_META: u8 = 0x3E;
const LE_ADV_REPORT: u8 = 0x02;
const LE_EXT_ADV_REPORT: u8 = 0x0D;

#[repr(C)]
struct SockaddrHci { family: libc::sa_family_t, dev: u16, channel: u16 }

#[repr(C)]
struct HciFilter { type_mask: u32, event_mask: [u32; 2], opcode: u16 }

pub struct Hci { fd: libc::c_int }

impl Drop for Hci {
    fn drop(&mut self) { unsafe { libc::close(self.fd); } }
}

fn err<T>(r: libc::c_int, v: T) -> io::Result<T> { if r < 0 { Err(io::Error::last_os_error()) } else { Ok(v) } }

impl Hci {
    pub fn open(dev: u16) -> io::Result<Self> {
        let fd = unsafe { libc::socket(AF_BLUETOOTH, libc::SOCK_RAW | libc::SOCK_CLOEXEC, BTPROTO_HCI) };
        let h = err(fd, Hci { fd })?;
        let a = SockaddrHci { family: AF_BLUETOOTH as libc::sa_family_t, dev, channel: HCI_CHANNEL_RAW };
        err(unsafe { libc::bind(h.fd, &a as *const _ as *const libc::sockaddr, std::mem::size_of::<SockaddrHci>() as u32) }, ())?;
        let mut f = HciFilter { type_mask: 1 << HCI_EVENT_PKT, event_mask: [0; 2], opcode: 0 };
        for e in [EVT_CMD_COMPLETE, EVT_CMD_STATUS, EVT_LE_META] { f.event_mask[(e >> 5) as usize] |= 1 << (e & 31); }
        err(unsafe { libc::setsockopt(h.fd, SOL_HCI, HCI_FILTER, &f as *const _ as *const libc::c_void, std::mem::size_of::<HciFilter>() as u32) }, ())?;
        let tv = libc::timeval { tv_sec: 1, tv_usec: 0 };
        err(unsafe { libc::setsockopt(h.fd, libc::SOL_SOCKET, libc::SO_RCVTIMEO, &tv as *const _ as *const libc::c_void, std::mem::size_of::<libc::timeval>() as u32) }, ())?;
        Ok(h)
    }

    /// Send an LE command and wait (up to ~2 s) for its status. 0 = success.
    fn cmd(&self, ocf: u16, params: &[u8]) -> io::Result<u8> {
        let op = (0x08u16 << 10) | ocf; // OGF 0x08: LE controller
        let mut p = vec![HCI_COMMAND_PKT, op as u8, (op >> 8) as u8, params.len() as u8];
        p.extend_from_slice(params);
        let n = unsafe { libc::write(self.fd, p.as_ptr() as *const libc::c_void, p.len()) };
        err(n as libc::c_int, ())?;
        let mut buf = [0u8; 300];
        for _ in 0..20 {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 { break; }
            let b = &buf[..n as usize];
            if b.len() >= 7 && b[0] == HCI_EVENT_PKT && b[1] == EVT_CMD_COMPLETE && u16::from_le_bytes([b[4], b[5]]) == op { return Ok(b[6]); }
            if b.len() >= 7 && b[0] == HCI_EVENT_PKT && b[1] == EVT_CMD_STATUS && u16::from_le_bytes([b[5], b[6]]) == op { return Ok(b[3]); }
        }
        Ok(0xFF)
    }

    /// Passive scan, 100 % duty (interval = window = 10 ms), duplicates reported. Legacy LE
    /// scan first; a controller the host drives with extended commands (BT 5, e.g. Intel
    /// AX211) refuses legacy ones, so then the extended scan. If both are refused (BlueZ is
    /// already scanning), reports still arrive. Returns a short description of what took.
    pub fn start_scan(&self) -> io::Result<String> {
        let _ = self.cmd(0x000C, &[0x00, 0x00]);
        let p = self.cmd(0x000B, &[0x00, 0x10, 0x00, 0x10, 0x00, 0x00, 0x00])?;
        let e = self.cmd(0x000C, &[0x01, 0x00])?;
        if p == 0 && e == 0 { return Ok("legacy LE scan on".into()); }
        let _ = self.cmd(0x0042, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
        let xp = self.cmd(0x0041, &[0x00, 0x00, 0x01, 0x00, 0x10, 0x00, 0x10, 0x00])?;
        let xe = self.cmd(0x0042, &[0x01, 0x00, 0x00, 0x00, 0x00, 0x00])?;
        if xp == 0 && xe == 0 { return Ok("extended LE scan on".into()); }
        Ok(format!("controller kept its own scan (legacy {p:#04x}/{e:#04x}, extended {xp:#04x}/{xe:#04x}); listening"))
    }

    /// Turn our scan off again (both kinds), so BlueZ finds the controller as it left it.
    pub fn stop_scan(&self) {
        let _ = self.cmd(0x000C, &[0x00, 0x00]);
        let _ = self.cmd(0x0042, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    }

    /// Read one event (1 s timeout) and call `f(address, manufacturer data)` for every
    /// manufacturer-specific AD structure in it. Ok(false) on timeout.
    pub fn read(&self, f: &mut dyn FnMut([u8; 6], u16, &[u8])) -> io::Result<bool> {
        let mut buf = [0u8; 300];
        let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let e = io::Error::last_os_error();
            return match e.kind() { io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut | io::ErrorKind::Interrupted => Ok(false), _ => Err(e) };
        }
        parse_event(&buf[..n as usize], f);
        Ok(true)
    }
}

/// Parse one HCI event packet (with its 0x04 type byte).
pub fn parse_event(b: &[u8], f: &mut dyn FnMut([u8; 6], u16, &[u8])) {
    if b.len() < 4 || b[0] != HCI_EVENT_PKT || b[1] != EVT_LE_META { return; }
    let d = &b[3..b.len().min(3 + b[2] as usize)];
    let Some((&sub, d)) = d.split_first() else { return };
    let Some((&num, mut r)) = d.split_first() else { return };
    for _ in 0..num {
        let (addr_at, len_at) = match sub { LE_ADV_REPORT => (2, 8), LE_EXT_ADV_REPORT => (3, 23), _ => return };
        if r.len() <= len_at { return; }
        let len = r[len_at] as usize;
        let end = len_at + 1 + len;
        if r.len() < end { return; }
        let mut addr = [0u8; 6];
        addr.copy_from_slice(&r[addr_at..addr_at + 6]);
        for_each_mfg(&r[len_at + 1..end], &mut |c, m| f(addr, c, m));
        r = &r[(end + if sub == LE_ADV_REPORT { 1 } else { 0 }).min(r.len())..]; // legacy: trailing RSSI
    }
}

/// Manufacturer-specific AD structures (type 0xFF): (company id, payload after it).
pub fn for_each_mfg(mut ad: &[u8], f: &mut dyn FnMut(u16, &[u8])) {
    while let Some((&len, rest)) = ad.split_first() {
        let len = len as usize;
        if len == 0 || rest.len() < len { return; }
        let (s, next) = rest.split_at(len);
        if s[0] == 0xFF && s.len() >= 3 { f(u16::from_le_bytes([s[1], s[2]]), &s[3..]); }
        ad = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_and_extended_reports() {
        let mfg = [b'H', b'C', 7, 0x02, 1, 2, 3];
        let mut ad = vec![2, 0x01, 0x06, (mfg.len() + 3) as u8, 0xFF, 0xFF, 0xFF];
        ad.extend_from_slice(&mfg);
        // legacy: evt_type, addr_type, addr[6], len, data, rssi
        let mut rep = vec![0x00, 0x01, 1, 2, 3, 4, 5, 6, ad.len() as u8];
        rep.extend_from_slice(&ad);
        rep.push(0xC0);
        let mut ev = vec![HCI_EVENT_PKT, EVT_LE_META, 0, LE_ADV_REPORT, 1];
        ev.extend_from_slice(&rep);
        ev[2] = (ev.len() - 3) as u8;
        let mut got = vec![];
        parse_event(&ev, &mut |a, c, m| got.push((a, c, m.to_vec())));
        assert_eq!(got, vec![([1, 2, 3, 4, 5, 6], 0xFFFF, mfg.to_vec())]);
        // extended: evt_type u16, addr_type, addr[6], phy1, phy2, sid, tx, rssi, interval u16, daddr_type, daddr[6], len, data
        let mut rep = vec![0x13, 0x00, 0x01, 9, 8, 7, 6, 5, 4, 1, 0, 0xFF, 0x7F, 0xC0, 0, 0, 0, 0, 0, 0, 0, 0, 0, ad.len() as u8];
        rep.extend_from_slice(&ad);
        let mut ev = vec![HCI_EVENT_PKT, EVT_LE_META, 0, LE_EXT_ADV_REPORT, 1];
        ev.extend_from_slice(&rep);
        ev[2] = (ev.len() - 3) as u8;
        got.clear();
        parse_event(&ev, &mut |a, c, m| got.push((a, c, m.to_vec())));
        assert_eq!(got, vec![([9, 8, 7, 6, 5, 4], 0xFFFF, mfg.to_vec())]);
        // truncated input never panics
        for n in 0..ev.len() { parse_event(&ev[..n], &mut |_, _, _| {}); }
    }
}
