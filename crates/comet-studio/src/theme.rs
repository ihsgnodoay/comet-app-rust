//! Comet Dark 和其余 14 套主题。颜色用 0xRRGGBB 或 0xRRGGBBAA。

#[derive(Clone, Copy)]
pub struct Palette {
    pub id: &'static str,
    pub name: &'static str,
    pub sub: &'static str,
    pub light: bool,
    pub bg0: u32,
    pub bg1: u32,
    pub bg2: u32,
    pub bg3: u32,
    pub line: u32,
    pub line2: u32,
    pub t1: u32,
    pub t2: u32,
    pub t3: u32,
    pub acc: u32,
    pub acc2: u32,
    pub ok: u32,
    pub warn: u32,
    pub err: u32,
    pub rx: u32,
    pub tx: u32,
    pub sys: u32,
    pub log: u32,
}

pub const THEMES: &[Palette] = &[
    Palette { id: "comet-dark", name: "Comet Dark", sub: "深色 · 冷蓝", light: false, bg0: 0x0B0E1A, bg1: 0x101322, bg2: 0x161B2E, bg3: 0x1C2238, line: 0x96AADC17, line2: 0x96AADC2B, t1: 0xC9D1E3, t2: 0x8A93A8, t3: 0x5C657C, acc: 0x3B8CFF, acc2: 0x6AA5FF, ok: 0x21B568, warn: 0xFFD166, err: 0xF25E61, rx: 0x6FD3E8, tx: 0xAC9CFF, sys: 0x7C879F, log: 0xC9D1E3 },
    Palette { id: "midnight", name: "Midnight", sub: "深色 · 靛蓝", light: false, bg0: 0x060812, bg1: 0x0A0D1C, bg2: 0x111529, bg3: 0x181D35, line: 0x8CA0FF1A, line2: 0x8CA0FF33, t1: 0xCBD2EC, t2: 0x8B92B5, t3: 0x5B6288, acc: 0x6E8BFF, acc2: 0x93A8FF, ok: 0x2FC98A, warn: 0xFFCF6B, err: 0xFF6B7A, rx: 0x7DE0F0, tx: 0xB9A6FF, sys: 0x7C84A8, log: 0xCBD2EC },
    Palette { id: "graphite", name: "Graphite", sub: "深色 · 石墨灰", light: false, bg0: 0x0D0E11, bg1: 0x121316, bg2: 0x191B20, bg3: 0x21242B, line: 0xB4B9C31A, line2: 0xB4B9C330, t1: 0xD2D4D9, t2: 0x8E9299, t3: 0x62666D, acc: 0x4CC9C0, acc2: 0x6FE0D7, ok: 0x3FC98A, warn: 0xE8C15A, err: 0xE8685E, rx: 0x6FD8D0, tx: 0xA9B4C4, sys: 0x7A7F87, log: 0xD2D4D9 },
    Palette { id: "forest", name: "Forest", sub: "深色 · 松绿", light: false, bg0: 0x080D0A, bg1: 0x0C120E, bg2: 0x121A15, bg3: 0x18231C, line: 0x8CC8A01A, line2: 0x8CC8A030, t1: 0xC6D6CB, t2: 0x86A090, t3: 0x5A7264, acc: 0x35C27A, acc2: 0x5ADB9B, ok: 0x35C27A, warn: 0xE5C263, err: 0xE06A5E, rx: 0x7FD9AE, tx: 0xB7C98E, sys: 0x6F8378, log: 0xC6D6CB },
    Palette { id: "amber", name: "Amber", sub: "深色 · 暖褐", light: false, bg0: 0x0F0C08, bg1: 0x14100A, bg2: 0x1B1610, bg3: 0x241D15, line: 0xDCBE961A, line2: 0xDCBE9630, t1: 0xDDD2C2, t2: 0xA2978A, t3: 0x736A5E, acc: 0xF0A24B, acc2: 0xFFBD75, ok: 0x4FC08A, warn: 0xF0C24B, err: 0xE8694F, rx: 0xF0B27A, tx: 0xC9A6E8, sys: 0x8A8072, log: 0xDDD2C2 },
    Palette { id: "homebrew", name: "Homebrew", sub: "深色 · 终端绿", light: false, bg0: 0x040605, bg1: 0x0A0E0B, bg2: 0x101714, bg3: 0x18211C, line: 0x82BE961F, line2: 0x96DCAA3D, t1: 0xE4F2E8, t2: 0x8EAA98, t3: 0x5C7364, acc: 0x3DDC84, acc2: 0x6EE7A4, ok: 0x3DDC84, warn: 0xE6C36A, err: 0xF07178, rx: 0x7DFFC3, tx: 0x79D0E0, sys: 0x7AA2FF, log: 0x00B400 },
    Palette { id: "comet-light", name: "Comet Light", sub: "浅色 · 冷蓝", light: true, bg0: 0xF2F5FB, bg1: 0xFFFFFF, bg2: 0xF6F8FD, bg3: 0xEAEFF8, line: 0x1E37641A, line2: 0x1E376430, t1: 0x1B2437, t2: 0x5A6580, t3: 0x8791A6, acc: 0x2F7CF6, acc2: 0x1F65DE, ok: 0x1A9E5C, warn: 0xB8860B, err: 0xD9453F, rx: 0x0A7286, tx: 0x6F5BD0, sys: 0x78839A, log: 0x1B2437 },
    Palette { id: "paper", name: "Paper", sub: "浅色 · 米白", light: true, bg0: 0xF7F4EC, bg1: 0xFFFDF8, bg2: 0xF3EEE3, bg3: 0xE9E2D3, line: 0x5A46281F, line2: 0x5A462838, t1: 0x2B2418, t2: 0x6B5F4C, t3: 0xA09580, acc: 0xB4622A, acc2: 0x8F4A1D, ok: 0x3E8E5A, warn: 0xA9761B, err: 0xC24B3E, rx: 0x236970, tx: 0x74519B, sys: 0x8A7E6B, log: 0x2B2418 },
    Palette { id: "neon", name: "Neon", sub: "深色 · 霓虹", light: false, bg0: 0x05060A, bg1: 0x090B12, bg2: 0x0F121C, bg3: 0x161A28, line: 0xFF78B41A, line2: 0xFF78B433, t1: 0xD8DDF0, t2: 0x8B93B0, t3: 0x5B6280, acc: 0xFF4D8D, acc2: 0xFF7AAB, ok: 0x2EE6A8, warn: 0xFFD166, err: 0xFF5470, rx: 0x56E8FF, tx: 0xC08BFF, sys: 0x7A82A0, log: 0xD8DDF0 },
    Palette { id: "orchid", name: "Orchid", sub: "深色 · 紫罗兰", light: false, bg0: 0x100D14, bg1: 0x18141F, bg2: 0x241E2B, bg3: 0x312B3B, line: 0xCBC1D81A, line2: 0xCBC1D833, t1: 0xE5DDED, t2: 0x9C94A6, t3: 0x746D7D, acc: 0x8151B8, acc2: 0x9768CC, ok: 0x53AD83, warn: 0xEBAC2F, err: 0xD64D56, rx: 0x5ACAD6, tx: 0xE09655, sys: 0x908A99, log: 0xE5DDED },
    Palette { id: "tide", name: "Tide", sub: "深色 · 深海青", light: false, bg0: 0x0B0F12, bg1: 0x12191C, bg2: 0x1C2429, bg3: 0x283338, line: 0xC4D6DA1A, line2: 0xC4D6DA33, t1: 0xDAEAED, t2: 0x92A2A6, t3: 0x6B797D, acc: 0x337F87, acc2: 0x53A4AD, ok: 0x4F9E81, warn: 0xEBA42A, err: 0xD65A51, rx: 0x64D1B0, tx: 0xDBA660, sys: 0x8E999E, log: 0x008000 },
    Palette { id: "sakura", name: "Sakura", sub: "浅色 · 樱粉", light: true, bg0: 0xFCF2F5, bg1: 0xFFFAFB, bg2: 0xF7E6EA, bg3: 0xEDD5DB, line: 0x5A32411A, line2: 0x5A324133, t1: 0x292123, t2: 0x5C4F54, t3: 0x807177, acc: 0xA3415A, acc2: 0x852D43, ok: 0x276149, warn: 0x8A570B, err: 0x731D24, rx: 0x1D5661, tx: 0x573F73, sys: 0x756C70, log: 0x292123 },
    Palette { id: "phosphor", name: "Phosphor", sub: "深色 · 黑底绿字", light: false, bg0: 0x050706, bg1: 0x0B0F0C, bg2: 0x131A16, bg3: 0x1B2520, line: 0xA0BEAA1A, line2: 0xA0BEAA33, t1: 0xD5DDD7, t2: 0x8B998F, t3: 0x5F6D63, acc: 0x0E7A3E, acc2: 0x15914B, ok: 0x3DDC84, warn: 0xE6B85C, err: 0xE06A5E, rx: 0x5ACAD6, tx: 0xD9A441, sys: 0x7E8B81, log: 0x00B400 },
    Palette { id: "xaiai", name: "XAIAI", sub: "深色 · 冷灰钢蓝", light: false, bg0: 0x0F1114, bg1: 0x15181C, bg2: 0x1B1F24, bg3: 0x242930, line: 0xD6DCE414, line2: 0xD6DCE426, t1: 0xE6E8EC, t2: 0xA6ADB8, t3: 0x868D99, acc: 0x8AAAE6, acc2: 0xA3BDEA, ok: 0x5EBE8C, warn: 0xD4B36A, err: 0xE08078, rx: 0xB7BEC8, tx: 0x9AA3AE, sys: 0x868D99, log: 0x00B400 },
    Palette { id: "nightfall", name: "Nightfall", sub: "深色 · 夜航", light: false, bg0: 0x101214, bg1: 0x171A1D, bg2: 0x202428, bg3: 0x2C3136, line: 0xDCE8F01A, line2: 0xDCE8F033, t1: 0xE5EBED, t2: 0xB6C2C9, t3: 0x96A3AD, acc: 0x60DFC0, acc2: 0x8CEBD3, ok: 0x93DF96, warn: 0xFFD073, err: 0xFF858D, rx: 0x84CBFF, tx: 0xFFB88A, sys: 0xA7B4C2, log: 0xE5EBED },
];

pub fn theme(id: &str) -> &'static Palette {
    THEMES.iter().find(|theme| theme.id == id).unwrap_or(&THEMES[0])
}

pub const FONTS: &[(&str, &str)] = &[
    ("jetbrains", "JetBrains Mono"),
    ("cascadia", "Cascadia Code"),
    ("consolas", "Consolas"),
    ("sourcecode", "Source Code Pro"),
    ("fira", "Fira Code"),
];

pub fn font_family(id: &str) -> &'static str {
    FONTS.iter().find(|(key, _)| *key == id).map(|(_, name)| *name).unwrap_or("JetBrains Mono")
}
