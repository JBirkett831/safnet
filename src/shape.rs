//! The drop's real outline, from meniscus's motion socket.
//!
//! meniscus clips each window to a superellipse that rounds toward a circle
//! when small and squares off when big, and scales the app's picture without
//! saying so. An app that sends `shape` on `$XDG_RUNTIME_DIR/meniscus-motion.sock`
//! hears `shape <window number> <a> <b> <n>` whenever a window's visible
//! outline changes, in the app's own surface px. Without the socket nothing
//! happens and the chrome keeps laying out for `Outline::inscribed`.

use gtk::{gio, gio::prelude::*, glib};

use crate::outline::Outline;

/// `shape <n> <a> <b> <exponent>` as a window number and its outline.
/// Anything else (the socket's motion lines, say) is None.
pub fn parse(line: &str) -> Option<(usize, Outline)> {
    let mut fields = line.strip_prefix("shape ")?.split_whitespace();
    let number = fields.next()?.parse().ok()?;
    let mut num = || -> Option<f64> {
        let v: f64 = fields.next()?.parse().ok()?;
        (v.is_finite() && v > 0.0).then_some(v)
    };
    let (a, b, n) = (num()?, num()?, num()?);
    if fields.next().is_some() {
        return None;
    }
    Some((number, Outline { a, b, n }))
}

/// Where meniscus serves the socket (`$MENISCUS_MOTION_SOCKET` overrides,
/// as it does for meniscus).
fn socket_path() -> Option<std::path::PathBuf> {
    if let Some(path) = std::env::var_os("MENISCUS_MOTION_SOCKET") {
        return Some(path.into());
    }
    let dir = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(std::path::PathBuf::from(dir).join("meniscus-motion.sock"))
}

/// Asks meniscus for the outlines of this app's windows and calls `on_shape`
/// with each (window number, outline) on the main loop. One connection per
/// app. On any failure or when meniscus hangs up it just stops: the chrome
/// keeps its last outline (or the inscribed circle).
pub fn connect(on_shape: impl Fn(usize, Outline) + 'static) {
    let Some(path) = socket_path() else { return };
    glib::spawn_future_local(async move {
        let address = gio::UnixSocketAddress::new(&path);
        let Ok(conn) = gio::SocketClient::new().connect_future(&address).await else {
            return;
        };
        let ask = conn
            .output_stream()
            .write_all_future(b"shape\n", glib::Priority::DEFAULT)
            .await;
        if ask.is_err() {
            return;
        }
        let lines = gio::DataInputStream::new(&conn.input_stream());
        while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
            if let Some((number, outline)) = parse(&line) {
                on_shape(number, outline);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_shape_lines() {
        assert_eq!(
            parse("shape 1 300.0 200.0 2.000"),
            Some((
                1,
                Outline {
                    a: 300.,
                    b: 200.,
                    n: 2.
                }
            ))
        );
        assert_eq!(parse("0 123 1.0 2.0 3.0"), None);
        assert_eq!(parse("shape x"), None);
    }
}
