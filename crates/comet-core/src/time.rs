//! 日志时间戳：统一使用系统本地时间（此前按 Unix 时间取模，显示的是 UTC，比本地慢 8 小时）。

/// 本地时间 `HH:MM:SS.mmm`。
pub fn local_stamp() -> String {
    let (hour, minute, second, ms) = local_clock();
    format!("{hour:02}:{minute:02}:{second:02}.{ms:03}")
}

#[cfg(windows)]
fn local_clock() -> (u32, u32, u32, u32) {
    #[repr(C)]
    struct SystemTime {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetLocalTime(time: *mut SystemTime);
    }
    let mut time = SystemTime {
        year: 0,
        month: 0,
        day_of_week: 0,
        day: 0,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut time) };
    (
        time.hour as u32,
        time.minute as u32,
        time.second as u32,
        time.milliseconds as u32,
    )
}

#[cfg(not(windows))]
fn local_clock() -> (u32, u32, u32, u32) {
    let millis = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let ms = (millis % 1000) as u32;
    let secs = ((millis / 1000) % 86_400) as u32;
    (secs / 3600, (secs % 3600) / 60, secs % 60, ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_has_clock_shape() {
        let stamp = local_stamp();
        let bytes = stamp.as_bytes();
        assert_eq!(bytes.len(), 12);
        assert_eq!(bytes[2], b':');
        assert_eq!(bytes[5], b':');
        assert_eq!(bytes[8], b'.');
        assert!(stamp.chars().filter(|c| c.is_ascii_digit()).count() == 9);
    }
}
