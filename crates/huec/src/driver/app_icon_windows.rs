// A self-contained Windows x64 COFF resource object. No RC compiler, SDK
// executable or shell invocation is required. The bundled LLD merges these
// conventional .rsrc$01 (directory) and .rsrc$02 (payload) sections.
use hue::resolve::ApplicationIcon;

const SIZES: &[u32] = &[16, 24, 32, 48, 64, 128, 256];
const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;
const LANGUAGE: u32 = 0x0409;

fn u16_at(data: &mut [u8], offset: usize, value: u16) {
    data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}
fn u32_at(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn push_u16(data: &mut Vec<u8>, value: u16) {
    data.extend_from_slice(&value.to_le_bytes());
}
fn push_u32(data: &mut Vec<u8>, value: u32) {
    data.extend_from_slice(&value.to_le_bytes());
}

fn dib(icon: &ApplicationIcon, size: u32) -> Result<Vec<u8>, String> {
    let pixels = icon.rgba_at(size)?;
    let n = size as usize;
    let stride = n.div_ceil(32) * 4;
    let mut bytes = vec![0; 40];
    // BITMAPINFOHEADER: 32-bit BGRA XOR image plus padded monochrome AND
    // mask, both bottom-up. The doubled height includes the AND mask.
    u32_at(&mut bytes, 0, 40);
    u32_at(&mut bytes, 4, size);
    u32_at(&mut bytes, 8, size * 2);
    u16_at(&mut bytes, 12, 1);
    u16_at(&mut bytes, 14, 32);
    u32_at(&mut bytes, 20, (n * n * 4 + n * stride) as u32);
    for y in (0..n).rev() {
        for x in 0..n {
            let p = (y * n + x) * 4;
            bytes.extend_from_slice(&[pixels[p + 2], pixels[p + 1], pixels[p], pixels[p + 3]]);
        }
    }
    for y in (0..n).rev() {
        let mut row = vec![0u8; stride];
        for x in 0..n {
            if pixels[(y * n + x) * 4 + 3] == 0 {
                row[x / 8] |= 0x80 >> (x % 8);
            }
        }
        bytes.extend_from_slice(&row);
    }
    Ok(bytes)
}

struct Tree {
    dir: Vec<u8>,
    payload: Vec<u8>,
    relocations: Vec<u32>,
}

impl Tree {
    fn new() -> Self {
        Self { dir: Vec::new(), payload: Vec::new(), relocations: Vec::new() }
    }

    fn directory(&mut self, count: usize) -> usize {
        let offset = self.dir.len();
        self.dir.resize(offset + 16 + count * 8, 0);
        // IMAGE_RESOURCE_DIRECTORY.NumberOfIdEntries; all names are integer IDs.
        u16_at(&mut self.dir, offset + 14, count as u16);
        offset
    }

    fn entry(&mut self, parent: usize, index: usize, id: u32, offset: usize, branch: bool) {
        let base = parent + 16 + index * 8;
        u32_at(&mut self.dir, base, id);
        u32_at(&mut self.dir, base + 4, offset as u32 | if branch { 0x8000_0000 } else { 0 });
    }

    fn leaf(&mut self, parent: usize, index: usize, id: u32, bytes: &[u8]) {
        let names = self.directory(1);
        self.entry(parent, index, id, names, true);
        let data = self.dir.len();
        self.dir.resize(data + 16, 0);
        self.entry(names, 0, LANGUAGE, data, false);
        let payload = self.payload.len();
        u32_at(&mut self.dir, data, payload as u32);
        // Relocate IMAGE_RESOURCE_DATA_ENTRY.OffsetToData to the linked RVA
        // of .rsrc$02, retaining this payload addend.
        self.relocations.push(data as u32);
        u32_at(&mut self.dir, data + 4, bytes.len() as u32);
        self.payload.extend_from_slice(bytes);
        self.payload.resize(self.payload.len().next_multiple_of(4), 0);
    }

    fn object(self) -> Vec<u8> {
        const HEADER: usize = 20 + 2 * 40;
        let section_1 = HEADER;
        let section_2 = section_1 + self.dir.len();
        let relocation_table = section_2 + self.payload.len();
        let symbol_table = relocation_table + self.relocations.len() * 10;
        let mut result = vec![0; HEADER];
        u16_at(&mut result, 0, 0x8664); // IMAGE_FILE_MACHINE_AMD64
        u16_at(&mut result, 2, 2);
        u32_at(&mut result, 8, symbol_table as u32);
        u32_at(&mut result, 12, 2); // section symbol and its auxiliary record
        // Both sections are initialized, readable, and 4-byte aligned.
        const FLAGS: u32 = 0x4030_0040;
        result[20..28].copy_from_slice(b".rsrc$01");
        u32_at(&mut result, 20 + 16, self.dir.len() as u32);
        u32_at(&mut result, 20 + 20, section_1 as u32);
        u32_at(&mut result, 20 + 24, relocation_table as u32);
        u16_at(&mut result, 20 + 32, self.relocations.len() as u16);
        u32_at(&mut result, 20 + 36, FLAGS);
        result[60..68].copy_from_slice(b".rsrc$02");
        u32_at(&mut result, 60 + 16, self.payload.len() as u32);
        u32_at(&mut result, 60 + 20, section_2 as u32);
        u32_at(&mut result, 60 + 36, FLAGS);
        result.extend_from_slice(&self.dir);
        result.extend_from_slice(&self.payload);
        for offset in self.relocations {
            push_u32(&mut result, offset);
            push_u32(&mut result, 0); // .rsrc$02 section symbol
            push_u16(&mut result, 0x0003); // IMAGE_REL_AMD64_ADDR32NB
        }
        let mut symbol = [0u8; 18];
        symbol[..8].copy_from_slice(b".rsrc$02");
        u16_at(&mut symbol, 12, 2);
        symbol[16] = 3; // IMAGE_SYM_CLASS_STATIC
        symbol[17] = 1; // auxiliary section definition
        result.extend_from_slice(&symbol);
        let mut auxiliary = [0u8; 18];
        u32_at(&mut auxiliary, 0, self.payload.len() as u32);
        result.extend_from_slice(&auxiliary);
        push_u32(&mut result, 4); // empty COFF string table
        result
    }
}

pub(super) fn resource_object(icon: &ApplicationIcon) -> Result<Vec<u8>, String> {
    let mut tree = Tree::new();
    let root = tree.directory(2);
    let images = tree.directory(SIZES.len());
    tree.entry(root, 0, RT_ICON, images, true);
    let groups = tree.directory(1);
    tree.entry(root, 1, RT_GROUP_ICON, groups, true);
    // GRPICONDIR is like an ICO directory, but each entry points at an
    // independent RT_ICON resource ID rather than a file offset.
    let mut group = Vec::new();
    push_u16(&mut group, 0);
    push_u16(&mut group, 1);
    push_u16(&mut group, SIZES.len() as u16);
    for (i, &size) in SIZES.iter().enumerate() {
        let id = (i + 1) as u16;
        let image = if size == 256 { icon.png_at(size)? } else { dib(icon, size)? };
        group.extend_from_slice(&[size as u8, size as u8, 0, 0]);
        push_u16(&mut group, 1);
        push_u16(&mut group, 32);
        push_u32(&mut group, image.len() as u32);
        push_u16(&mut group, id);
        tree.leaf(images, i, u32::from(id), &image);
    }
    tree.leaf(groups, 0, 1, &group);
    Ok(tree.object())
}
