//! Color names of X programs.

const NAMES: &str = "snow fffafa ghostwhite f8f8ff whitesmoke f5f5f5 gainsboro dcdcdc floralwhite fffaf0 \
oldlace fdf5e6 linen faf0e6 antiquewhite faebd7 papayawhip ffefd5 blanchedalmond ffebcd bisque ffe4c4 \
peachpuff ffdab9 navajowhite ffdead moccasin ffe4b5 cornsilk fff8dc ivory fffff0 lemonchiffon fffacd \
seashell fff5ee honeydew f0fff0 mintcream f5fffa azure f0ffff aliceblue f0f8ff lavender e6e6fa \
lavenderblush fff0f5 mistyrose ffe4e1 white ffffff black 000000 darkslategray 2f4f4f dimgray 696969 \
slategray 708090 lightslategray 778899 gray bebebe webgray 808080 x11gray bebebe lightgray d3d3d3 \
midnightblue 191970 navy 000080 navyblue 000080 cornflowerblue 6495ed darkslateblue 483d8b \
slateblue 6a5acd mediumslateblue 7b68ee lightslateblue 8470ff mediumblue 0000cd royalblue 4169e1 \
blue 0000ff dodgerblue 1e90ff deepskyblue 00bfff skyblue 87ceeb lightskyblue 87cefa steelblue 4682b4 \
lightsteelblue b0c4de lightblue add8e6 powderblue b0e0e6 paleturquoise afeeee darkturquoise 00ced1 \
mediumturquoise 48d1cc turquoise 40e0d0 cyan 00ffff aqua 00ffff lightcyan e0ffff cadetblue 5f9ea0 \
mediumaquamarine 66cdaa aquamarine 7fffd4 darkgreen 006400 darkolivegreen 556b2f darkseagreen 8fbc8f \
seagreen 2e8b57 mediumseagreen 3cb371 lightseagreen 20b2aa palegreen 98fb98 springgreen 00ff7f \
lawngreen 7cfc00 green 00ff00 lime 00ff00 webgreen 008000 chartreuse 7fff00 mediumspringgreen 00fa9a \
greenyellow adff2f limegreen 32cd32 yellowgreen 9acd32 forestgreen 228b22 olivedrab 6b8e23 olive 808000 \
darkkhaki bdb76b khaki f0e68c palegoldenrod eee8aa lightgoldenrodyellow fafad2 lightyellow ffffe0 \
yellow ffff00 gold ffd700 lightgoldenrod eedd82 goldenrod daa520 darkgoldenrod b8860b rosybrown bc8f8f \
indianred cd5c5c saddlebrown 8b4513 sienna a0522d peru cd853f burlywood deb887 beige f5f5dc wheat f5deb3 \
sandybrown f4a460 tan d2b48c chocolate d2691e firebrick b22222 brown a52a2a darksalmon e9967a \
salmon fa8072 lightsalmon ffa07a orange ffa500 darkorange ff8c00 coral ff7f50 lightcoral f08080 \
tomato ff6347 orangered ff4500 red ff0000 hotpink ff69b4 deeppink ff1493 pink ffc0cb lightpink ffb6c1 \
palevioletred db7093 maroon b03060 webmaroon 800000 mediumvioletred c71585 violetred d02090 \
magenta ff00ff fuchsia ff00ff violet ee82ee plum dda0dd orchid da70d6 mediumorchid ba55d3 \
darkorchid 9932cc darkviolet 9400d3 blueviolet 8a2be2 purple a020f0 webpurple 800080 \
mediumpurple 9370db thistle d8bfd8 darkblue 00008b darkcyan 008b8b darkmagenta 8b008b darkred 8b0000 \
lightgreen 90ee90 darkgray a9a9a9 crimson dc143c indigo 4b0082 silver c0c0c0 teal 008080";
/// First shades that differ from the plain color.
const FIRST: &str = "antiquewhite ffefdb slateblue 836fff royalblue 4876ff steelblue 63b8ff skyblue 87ceff \
lightskyblue b0e2ff slategray c6e2ff lightsteelblue cae1ff lightblue bfefff paleturquoise bbffff \
cadetblue 98f5ff turquoise 00f5ff darkslategray 97ffff darkseagreen c1ffc1 seagreen 54ff9f \
palegreen 9aff9a olivedrab c0ff3e darkolivegreen caff70 khaki fff68f lightgoldenrod ffec8b \
goldenrod ffc125 darkgoldenrod ffb90f rosybrown ffc1c1 indianred ff6a6a sienna ff8247 burlywood ffd39b \
wheat ffe7ba tan ffa54f chocolate ff7f24 firebrick ff3030 brown ff4040 salmon ff8c69 darkorange ff7f00 \
coral ff7256 hotpink ff6eb4 pink ffb5c5 lightpink ffaeb9 palevioletred ff82ab maroon ff34b3 \
violetred ff3e96 orchid ff83fa plum ffbbff mediumorchid e066ff darkorchid bf3eff purple 9b30ff \
mediumpurple ab82ff thistle ffe1ff";

fn get(list: &str, name: &str) -> Option<u32> {
    let mut words = list.split_whitespace();
    while let (Some(n), Some(v)) = (words.next(), words.next()) {
        if n == name {
            return u32::from_str_radix(v, 16).ok();
        }
    }
    None
}
/// The color with this name as 0xRRGGBB.
pub fn find(name: &[u8]) -> Option<u32> {
    let name: String = std::str::from_utf8(name)
        .ok()?
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase()
        .replace("grey", "gray");
    if let Some(c) = get(NAMES, &name) {
        return Some(c);
    }
    let base = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let n: u32 = name[base.len()..].parse().ok()?;
    if base == "gray" && n <= 100 {
        return Some(((n * 255 + 50) / 100) * 0x10101);
    }
    let first = get(FIRST, base).or_else(|| get(NAMES, base))?;
    let share = match n {
        1 => 1000,
        2 => 932,
        3 => 804,
        4 => 548,
        _ => return None,
    };
    let part = |s: u32| ((first >> s & 0xff) * share + 500) / 1000 << s;
    Some(part(16) | part(8) | part(0))
}

#[cfg(test)]
mod tests {
    #[test]
    fn x11_color_names_have_their_known_values() {
        for (name, color) in [
            ("Red", 0xff0000),
            ("light grey", 0xd3d3d3),
            ("gray50", 0x7f7f7f),
            ("Gray90", 0xe5e5e5),
            ("SteelBlue3", 0x4f94cd),
            ("blue4", 0x00008b),
        ] {
            let c = super::find(name.as_bytes()).unwrap();
            let far = |s: u32| ((c >> s & 0xff) as i32 - (color >> s & 0xff) as i32).abs();
            assert!(far(16) <= 1 && far(8) <= 1 && far(0) <= 1, "{name} {c:x}");
        }
        assert_eq!(super::find(b"nocolor"), None);
    }
}
