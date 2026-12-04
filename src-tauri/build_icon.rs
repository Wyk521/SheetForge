//! 将 ICO 文件转换为 Windows 资源文件（`.res`），无需额外依赖即可嵌入应用图标。

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const MEMORY_FLAGS: u16 = 0x1030;
const NEUTRAL_LANGUAGE: u16 = 0;
const ICO_HEADER: usize = 6;
const ICO_ENTRY: usize = 16;

pub fn icon_resources(ico: &[u8], group: u16) -> Option<Vec<u8>> {
    let word = |at: usize| Some(u16::from_le_bytes(ico.get(at..at + 2)?.try_into().ok()?));
    let long = |at: usize| Some(u32::from_le_bytes(ico.get(at..at + 4)?.try_into().ok()?));
    if word(0)? != 0 || word(2)? != 1 {
        return None;
    }
    let count = word(4)?;

    let mut res = Vec::new();
    push_resource(&mut res, 0, 0, 0, 0, &[]);

    let mut directory = vec![0, 0, 1, 0];
    directory.extend(count.to_le_bytes());
    for id in 1..=count {
        let entry = ICO_HEADER + ICO_ENTRY * usize::from(id - 1);
        let size = long(entry + 8)?;
        let offset = long(entry + 12)? as usize;
        let image = ico.get(offset..offset.checked_add(size as usize)?)?;
        push_resource(&mut res, RT_ICON, id, MEMORY_FLAGS, NEUTRAL_LANGUAGE, image);
        directory.extend(ico.get(entry..entry + 12)?);
        directory.extend(id.to_le_bytes());
    }
    push_resource(
        &mut res,
        RT_GROUP_ICON,
        group,
        MEMORY_FLAGS,
        NEUTRAL_LANGUAGE,
        &directory,
    );
    Some(res)
}

fn push_resource(res: &mut Vec<u8>, kind: u16, name: u16, flags: u16, language: u16, data: &[u8]) {
    res.extend((data.len() as u32).to_le_bytes());
    res.extend(32u32.to_le_bytes());
    res.extend([0xff, 0xff]);
    res.extend(kind.to_le_bytes());
    res.extend([0xff, 0xff]);
    res.extend(name.to_le_bytes());
    res.extend(0u32.to_le_bytes());
    res.extend(flags.to_le_bytes());
    res.extend(language.to_le_bytes());
    res.extend([0; 8]);
    res.extend(data);
    res.resize(res.len().next_multiple_of(4), 0);
}
