use object::{
    FileKind, Object, ObjectSection, ObjectSymbol, SectionFlags, SectionKind, SymbolKind, elf, pe,
    read::{
        elf::{Dyn, ElfFile, FileHeader, ProgramHeader},
        pe::{ImageNtHeaders, ImageOptionalHeader, PeFile},
    },
};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
};

const USAGE: &str =
    "Usage: hue size FILE [--map FILE] [--compare FILE [--compare-map FILE]] [--top N] [--json]";

pub(super) fn run(args: impl Iterator<Item = OsString>) -> Result<bool, String> {
    let opts = Options::parse(args)?;
    let current = analyze(&opts.path, opts.map.as_deref(), opts.top)?;
    let baseline = opts
        .baseline
        .as_ref()
        .map(|path| analyze(path, opts.baseline_map.as_deref(), opts.top))
        .transpose()?;
    let comparison = baseline.map(|baseline| Comparison::new(baseline, &current));
    if opts.json {
        let output = serde_json::json!({ "current": current, "comparison": comparison });
        println!(
            "{}",
            serde_json::to_string_pretty(&output).map_err(|err| err.to_string())?
        );
    } else {
        current.print();
        if let Some(comparison) = comparison {
            comparison.print();
        }
    }
    Ok(true)
}

struct Options {
    path: PathBuf,
    map: Option<PathBuf>,
    baseline: Option<PathBuf>,
    baseline_map: Option<PathBuf>,
    top: usize,
    json: bool,
}

impl Options {
    fn parse(mut args: impl Iterator<Item = OsString>) -> Result<Self, String> {
        let path = args.next().ok_or(USAGE)?;
        let mut opts = Self {
            path: path.into(),
            map: None,
            baseline: None,
            baseline_map: None,
            top: 10,
            json: false,
        };
        while let Some(flag) = args.next() {
            let mut value = || {
                args.next()
                    .ok_or_else(|| format!("missing value for {}", flag.to_string_lossy()))
            };
            match flag.to_str() {
                Some("--map") => opts.map = Some(value()?.into()),
                Some("--compare") => opts.baseline = Some(value()?.into()),
                Some("--compare-map") => opts.baseline_map = Some(value()?.into()),
                Some("--top") => {
                    opts.top = value()?
                        .to_str()
                        .and_then(|value| value.parse().ok())
                        .ok_or("--top expects a nonnegative integer")?;
                }
                Some("--json") => opts.json = true,
                _ => {
                    return Err(format!(
                        "unknown size option '{}'\n{USAGE}",
                        flag.to_string_lossy()
                    ));
                }
            }
        }
        if opts.baseline_map.is_some() && opts.baseline.is_none() {
            return Err("--compare-map requires --compare".into());
        }
        Ok(opts)
    }
}

// A category later in this list takes precedence when ranges overlap, for example
// when the PE import directory is inside .rdata.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Other,
    Code,
    Data,
    Unwind,
    Padding,
    Imports,
    Symbols,
    Debug,
    Certificates,
    Headers,
    Overlay,
}

impl Kind {
    const ALL: [Self; 11] = [
        Self::Other,
        Self::Code,
        Self::Data,
        Self::Unwind,
        Self::Padding,
        Self::Imports,
        Self::Symbols,
        Self::Debug,
        Self::Certificates,
        Self::Headers,
        Self::Overlay,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Other => "other",
            Self::Code => "code",
            Self::Data => "data",
            Self::Unwind => "unwind",
            Self::Padding => "padding",
            Self::Imports => "imports",
            Self::Symbols => "symbols",
            Self::Debug => "debug",
            Self::Certificates => "certificates",
            Self::Headers => "headers",
            Self::Overlay => "overlay",
        }
    }
}

#[derive(Default, Serialize)]
struct Breakdown {
    code: u64,
    data: u64,
    unwind: u64,
    imports: u64,
    symbols: u64,
    debug: u64,
    headers: u64,
    padding: u64,
    certificates: u64,
    other: u64,
    overlay: u64,
}

impl Breakdown {
    fn entries(&self) -> [(Kind, u64); 11] {
        [
            (Kind::Code, self.code),
            (Kind::Data, self.data),
            (Kind::Unwind, self.unwind),
            (Kind::Imports, self.imports),
            (Kind::Symbols, self.symbols),
            (Kind::Debug, self.debug),
            (Kind::Headers, self.headers),
            (Kind::Padding, self.padding),
            (Kind::Certificates, self.certificates),
            (Kind::Other, self.other),
            (Kind::Overlay, self.overlay),
        ]
    }

    fn record(&mut self, kind: Kind, bytes: u64) {
        let total = match kind {
            Kind::Other => &mut self.other,
            Kind::Code => &mut self.code,
            Kind::Data => &mut self.data,
            Kind::Unwind => &mut self.unwind,
            Kind::Padding => &mut self.padding,
            Kind::Imports => &mut self.imports,
            Kind::Symbols => &mut self.symbols,
            Kind::Debug => &mut self.debug,
            Kind::Certificates => &mut self.certificates,
            Kind::Headers => &mut self.headers,
            Kind::Overlay => &mut self.overlay,
        };
        *total += bytes;
    }
}

struct FileRanges<'a> {
    data: &'a [u8],
    events: Vec<(u64, usize, bool)>,
    end_alignment: u64,
}

impl<'a> FileRanges<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            events: Vec::new(),
            end_alignment: 0,
        }
    }

    fn add(&mut self, offset: u64, bytes: u64, kind: Kind) -> Result<(), String> {
        if bytes == 0 {
            return Ok(());
        }
        let end = offset
            .checked_add(bytes)
            .filter(|&end| end <= self.data.len() as u64)
            .ok_or_else(|| {
                format!(
                    "{} range at offset {offset:#x} exceeds file length",
                    kind.label()
                )
            })?;
        self.events.push((offset, kind as usize, true));
        self.events.push((end, kind as usize, false));
        Ok(())
    }

    fn zero_filled(&self, offset: u64, end: u64) -> bool {
        self.data
            .get(offset as usize..end as usize)
            .is_some_and(|bytes| bytes.iter().all(|&byte| byte == 0))
    }

    fn breakdown(mut self) -> Breakdown {
        self.events.sort_unstable();
        let mut active = [0usize; Kind::ALL.len()];
        let mut result = Breakdown::default();
        let mut offset = 0;
        for &(next, kind, start) in &self.events {
            if next > offset {
                let category = active
                    .iter()
                    .rposition(|&count| count != 0)
                    .map(|index| Kind::ALL[index]);
                let category = category.unwrap_or_else(|| {
                    if self.zero_filled(offset, next) {
                        Kind::Padding
                    } else {
                        Kind::Other
                    }
                });
                result.record(category, next - offset);
                offset = next;
            }
            if start {
                active[kind] += 1;
            } else {
                active[kind] -= 1;
            }
        }
        let end = self.data.len() as u64;
        let tail =
            if end == aligned_end(offset, self.end_alignment) && self.zero_filled(offset, end) {
                Kind::Padding
            } else {
                Kind::Overlay
            };
        result.record(tail, end - offset);
        result
    }
}

fn aligned_end(value: u64, alignment: u64) -> u64 {
    if alignment.is_power_of_two() {
        value.div_ceil(alignment) * alignment
    } else {
        value
    }
}

#[derive(Serialize)]
struct Section {
    name: String,
    kind: Kind,
    offset: u64,
    address: u64,
    file_bytes: u64,
    virtual_bytes: u64,
    padding_bytes: u64,
    #[serde(skip)]
    index: usize,
}

#[derive(Default, Serialize)]
struct Imports {
    libraries: BTreeMap<String, usize>,
    unassigned_symbols: usize,
    symbol_counts_available: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Extent {
    Estimated,
    Exact,
}

#[derive(Serialize)]
struct Contributor {
    name: String,
    section: String,
    address: u64,
    bytes: u64,
    extent: Extent,
}

#[derive(Serialize)]
struct InputObject {
    name: String,
    bytes: u64,
}

#[derive(Default, Serialize)]
struct Contributors {
    function_ranges: usize,
    constant_ranges: usize,
    data_ranges: usize,
    functions: Vec<Contributor>,
    constants: Vec<Contributor>,
    data: Vec<Contributor>,
    input_objects: Vec<InputObject>,
    map: Option<PathBuf>,
}

#[derive(Serialize)]
struct Report {
    path: PathBuf,
    format: &'static str,
    architecture: String,
    file_bytes: u64,
    breakdown: Breakdown,
    sections: Vec<Section>,
    imports: Imports,
    contributors: Contributors,
    debug_reference: Option<String>,
    #[serde(skip)]
    image_base: u64,
}

fn analyze(path: &Path, map: Option<&Path>, top: usize) -> Result<Report, String> {
    let data = fs::read(path).map_err(|err| format!("read '{}': {err}", path.display()))?;
    let layout = || match FileKind::parse(data.as_slice()).map_err(read_error)? {
        FileKind::Pe32 => {
            pe_report(PeFile::<pe::ImageNtHeaders32>::parse(data.as_slice()).map_err(read_error)?)
        }
        FileKind::Pe64 => {
            pe_report(PeFile::<pe::ImageNtHeaders64>::parse(data.as_slice()).map_err(read_error)?)
        }
        FileKind::Elf32 => elf_report(
            ElfFile::<object::elf::FileHeader32<object::Endianness>>::parse(data.as_slice())
                .map_err(read_error)?,
        ),
        FileKind::Elf64 => elf_report(
            ElfFile::<object::elf::FileHeader64<object::Endianness>>::parse(data.as_slice())
                .map_err(read_error)?,
        ),
        _ => Err("expected a PE or ELF executable".into()),
    };
    let mut report = layout().map_err(|err| format!("analyze '{}': {err}", path.display()))?;
    report.path = path.into();
    if let Some(map) = map {
        let contents =
            fs::read(map).map_err(|err| format!("read map '{}': {err}", map.display()))?;
        report.contributors = parse_map(&String::from_utf8_lossy(&contents), &report, top)
            .map_err(|err| format!("analyze map '{}': {err}", map.display()))?;
        report.contributors.map = Some(map.into());
    } else {
        report.contributors.limit(top);
    }
    Ok(report)
}

fn read_error(err: object::Error) -> String {
    err.to_string()
}

fn section_kind(name: &str, kind: SectionKind) -> Kind {
    let name = name.trim_start_matches('.');
    if name.starts_with("debug")
        || name.starts_with("zdebug")
        || matches!(
            name,
            "gnu_debuglink" | "gnu_debugaltlink" | "stab" | "stabstr"
        )
        || kind == SectionKind::Debug
    {
        return Kind::Debug;
    }
    match name {
        "symtab" | "strtab" | "dynsym" | "shstrtab" => Kind::Symbols,
        "eh_frame" | "eh_frame_hdr" | "pdata" | "xdata" | "gcc_except_table" | "ARM.exidx"
        | "ARM.extab" => Kind::Unwind,
        "idata" | "didat" | "dynamic" | "dynstr" | "gnu.version_r" | "got.plt" | "rel.plt"
        | "rela.plt" => Kind::Imports,
        _ => match kind {
            SectionKind::Text => Kind::Code,
            SectionKind::Data
            | SectionKind::ReadOnlyData
            | SectionKind::ReadOnlyString
            | SectionKind::Tls => Kind::Data,
            _ => Kind::Other,
        },
    }
}

fn section_info<'data>(section: &impl ObjectSection<'data>, virtual_bytes: u64) -> Section {
    let name = section.name().unwrap_or("<unnamed>").to_owned();
    let (offset, file_bytes) = section.file_range().unwrap_or_default();
    Section {
        kind: section_kind(&name, section.kind()),
        name,
        offset,
        address: section.address(),
        file_bytes,
        virtual_bytes,
        padding_bytes: 0,
        index: section.index().0,
    }
}

fn elf_report<Elf: FileHeader>(file: ElfFile<'_, Elf>) -> Result<Report, String> {
    let data = file.data();
    let endian = file.endian();
    let header = file.elf_header();
    let tables = file.elf_section_table();
    let mut ranges = FileRanges::new(data);
    ranges.add(0, header.e_ehsize(endian).into(), Kind::Headers)?;
    ranges.add(
        header.e_phoff(endian).into(),
        u64::from(header.e_phentsize(endian)) * file.elf_program_headers().len() as u64,
        Kind::Headers,
    )?;
    ranges.add(
        header.e_shoff(endian).into(),
        u64::from(header.e_shentsize(endian)) * tables.len() as u64,
        Kind::Headers,
    )?;
    let mut sections = file
        .sections()
        .map(|section| {
            let mapped = matches!(section.flags(), SectionFlags::Elf { sh_flags, .. }
            if sh_flags.0 & u64::from(object::elf::SHF_ALLOC.0) != 0);
            section_info(&section, if mapped { section.size() } else { 0 })
        })
        .collect::<Vec<_>>();
    if sections.is_empty() {
        // Section headers are optional in ELF executables. Program headers still describe
        // the file-backed load segments, though they do not expose individual sections.
        for (index, program) in file.elf_program_headers().iter().enumerate() {
            if program.p_type(endian) != elf::PT_LOAD {
                continue;
            }
            let (offset, file_bytes) = program.file_range(endian);
            sections.push(Section {
                name: format!("LOAD[{index}]"),
                kind: if program.p_flags(endian).0 & elf::PF_X.0 != 0 {
                    Kind::Code
                } else {
                    Kind::Data
                },
                offset,
                address: program.p_vaddr(endian).into(),
                file_bytes,
                virtual_bytes: program.p_memsz(endian).into(),
                padding_bytes: 0,
                index,
            });
        }
    }
    for section in &sections {
        ranges.add(section.offset, section.file_bytes, section.kind)?;
    }
    let debug_reference = file
        .gnu_debuglink()
        .map_err(read_error)?
        .map(|(path, _)| String::from_utf8_lossy(path).into_owned());
    let mut result = report(&file, "ELF", sections, ranges, debug_reference)?;
    if tables.is_empty() {
        result.imports.symbol_counts_available = false;
        elf_segment_imports(&file, &mut result.imports)?;
    }
    Ok(result)
}

fn elf_segment_imports<Elf: FileHeader>(
    file: &ElfFile<'_, Elf>,
    imports: &mut Imports,
) -> Result<(), String> {
    let endian = file.endian();
    let data = file.data();
    let programs = file.elf_program_headers();
    let Some(program) = programs
        .iter()
        .find(|program| program.p_type(endian) == elf::PT_DYNAMIC)
    else {
        return Ok(());
    };
    let dynamic = program
        .dynamic(endian, data)
        .map_err(read_error)?
        .unwrap_or_default();
    let value = |tag| {
        dynamic
            .iter()
            .find(|row| row.tag(endian) == tag)
            .map(|row| row.val(endian))
    };
    let Some((address, bytes)) = value(elf::DT_STRTAB).zip(value(elf::DT_STRSZ)) else {
        return Ok(());
    };
    let strings = programs
        .iter()
        .find_map(|program| {
            program
                .data_range(endian, data, address, bytes)
                .ok()
                .flatten()
        })
        .ok_or("invalid ELF dynamic string table address")?;
    for row in dynamic
        .iter()
        .take_while(|row| row.tag(endian) != elf::DT_NULL)
    {
        if row.tag(endian) == elf::DT_NEEDED {
            let name = strings
                .get(row.val(endian) as usize..)
                .and_then(|suffix| {
                    suffix
                        .iter()
                        .position(|&byte| byte == 0)
                        .map(|end| &suffix[..end])
                })
                .ok_or("invalid ELF library name in dynamic table")?;
            imports
                .libraries
                .entry(String::from_utf8_lossy(name).into_owned())
                .or_default();
        }
    }
    Ok(())
}

fn pe_report<Pe: ImageNtHeaders>(file: PeFile<'_, Pe>) -> Result<Report, String> {
    use object::LittleEndian as LE;
    let data = file.data();
    let mut ranges = FileRanges::new(data);
    let nt = file.nt_headers();
    let coff = nt.file_header();
    let file_alignment = u64::from(nt.optional_header().file_alignment());
    ranges.end_alignment = file_alignment;
    let sections = file.section_table();
    let headers = u64::from(file.dos_header().nt_headers_offset())
        + 4
        + std::mem::size_of::<pe::ImageFileHeader>() as u64
        + u64::from(coff.size_of_optional_header.get(LE))
        + (sections.len() * pe::IMAGE_SIZEOF_SECTION_HEADER) as u64;
    ranges.add(0, headers, Kind::Headers)?;
    let padded_headers = u64::from(nt.optional_header().size_of_headers());
    if padded_headers > headers && ranges.zero_filled(headers, padded_headers) {
        ranges.add(headers, padded_headers - headers, Kind::Padding)?;
    }

    let mut section_info_list = Vec::new();
    for (section, raw) in file.sections().zip(sections.iter()) {
        let mut section = section_info(&section, section.size());
        section.offset = raw.pointer_to_raw_data.get(LE).into();
        section.file_bytes = raw.size_of_raw_data.get(LE).into();
        let tail_start = section.offset + section.virtual_bytes;
        if section.virtual_bytes > 0
            && section.file_bytes > section.virtual_bytes
            && section.file_bytes == aligned_end(section.virtual_bytes, file_alignment)
        {
            section.padding_bytes = section.file_bytes - section.virtual_bytes;
            ranges.add(tail_start, section.padding_bytes, Kind::Padding)?;
        }
        ranges.add(
            section.offset,
            section.file_bytes - section.padding_bytes,
            section.kind,
        )?;
        section_info_list.push(section);
    }

    let symbols = u64::from(coff.pointer_to_symbol_table.get(LE));
    if symbols != 0 {
        let bytes = u64::from(coff.number_of_symbols.get(LE)) * pe::IMAGE_SIZEOF_SYMBOL as u64;
        ranges.add(symbols, bytes, Kind::Symbols)?;
        let offset = (symbols + bytes) as usize;
        if let Some(length) = data.get(offset..offset + 4) {
            let length = u32::from_le_bytes(length.try_into().unwrap());
            ranges.add(offset as u64, length.into(), Kind::Symbols)?;
        }
    }
    for index in [
        pe::IMAGE_DIRECTORY_ENTRY_IMPORT,
        pe::IMAGE_DIRECTORY_ENTRY_IAT,
        pe::IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT,
    ] {
        if let Some(directory) = file.data_directory(index) {
            let (offset, bytes) = directory.file_range(&sections).map_err(read_error)?;
            ranges.add(offset.into(), bytes.into(), Kind::Imports)?;
        }
    }
    if let Some(directory) = file.data_directory(pe::IMAGE_DIRECTORY_ENTRY_SECURITY) {
        ranges.add(
            directory.virtual_address.get(LE).into(),
            directory.size.get(LE).into(),
            Kind::Certificates,
        )?;
    }
    if let Some(directory) = file.data_directory(pe::IMAGE_DIRECTORY_ENTRY_DEBUG) {
        let (offset, bytes) = directory.file_range(&sections).map_err(read_error)?;
        ranges.add(offset.into(), bytes.into(), Kind::Debug)?;
        let bytes = directory.data(data, &sections).map_err(read_error)?;
        let records = bytes.chunks_exact(std::mem::size_of::<pe::ImageDebugDirectory>());
        for record in records {
            let length = u32::from_le_bytes(record[16..20].try_into().unwrap());
            let start = u32::from_le_bytes(record[24..28].try_into().unwrap());
            if start != 0 {
                ranges.add(start.into(), length.into(), Kind::Debug)?;
            }
        }
    }
    let debug_reference = file
        .pdb_info()
        .map_err(read_error)?
        .filter(|info| !info.path().is_empty())
        .map(|info| String::from_utf8_lossy(info.path()).into_owned());
    report(&file, "PE", section_info_list, ranges, debug_reference)
}

fn report<'data>(
    file: &impl Object<'data>,
    format: &'static str,
    sections: Vec<Section>,
    ranges: FileRanges<'data>,
    debug_reference: Option<String>,
) -> Result<Report, String> {
    let mut imports = Imports {
        symbol_counts_available: true,
        ..Imports::default()
    };
    for library in file.import_libraries().map_err(read_error)? {
        imports
            .libraries
            .entry(String::from_utf8_lossy(library.map_err(read_error)?.name()).into_owned())
            .or_default();
    }
    for import in file.imports().map_err(read_error)? {
        let import = import.map_err(read_error)?;
        if import.library().is_empty() {
            imports.unassigned_symbols += 1;
        } else {
            *imports
                .libraries
                .entry(String::from_utf8_lossy(import.library()).into_owned())
                .or_default() += 1;
        }
    }
    let contributors = symbol_contributors(file, &sections);
    Ok(Report {
        path: PathBuf::new(),
        format,
        architecture: format!("{:?}", file.architecture()),
        file_bytes: ranges.data.len() as u64,
        breakdown: ranges.breakdown(),
        sections,
        imports,
        contributors,
        debug_reference,
        image_base: file.relative_address_base(),
    })
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ContributionKind {
    Function,
    Constant,
    Data,
}

fn contribution_kind(section: &Section) -> Option<ContributionKind> {
    match section.kind {
        Kind::Code => Some(ContributionKind::Function),
        Kind::Data
            if matches!(
                section.name.as_str(),
                ".rodata" | ".rdata" | ".srodata" | ".rodata1"
            ) || section.name.starts_with(".rodata.") =>
        {
            Some(ContributionKind::Constant)
        }
        Kind::Data => Some(ContributionKind::Data),
        _ => None,
    }
}

impl Contributors {
    fn add(
        &mut self,
        kind: ContributionKind,
        section: &Section,
        name: String,
        address: u64,
        bytes: u64,
        extent: Extent,
    ) {
        let list = match kind {
            ContributionKind::Function => &mut self.functions,
            ContributionKind::Constant => &mut self.constants,
            ContributionKind::Data => &mut self.data,
        };
        list.push(Contributor {
            name,
            section: section.name.clone(),
            address,
            bytes,
            extent,
        });
    }

    fn limit(&mut self, top: usize) {
        for (list, count) in [
            (&mut self.functions, &mut self.function_ranges),
            (&mut self.constants, &mut self.constant_ranges),
            (&mut self.data, &mut self.data_ranges),
        ] {
            list.sort_unstable_by(|a, b| {
                (&a.section, a.address, a.extent)
                    .cmp(&(&b.section, b.address, b.extent))
                    .then_with(|| b.bytes.cmp(&a.bytes))
                    .then_with(|| a.name.cmp(&b.name))
            });
            // Equal addresses can be aliases. Prefer a trustworthy size and count the storage once.
            list.dedup_by(|b, a| {
                if a.section != b.section || a.address != b.address {
                    return false;
                }
                if b.extent > a.extent {
                    std::mem::swap(a, b);
                }
                true
            });
            *count = list.len();
            list.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
            list.truncate(top);
        }
    }
}

struct Symbol {
    name: String,
    address: u64,
    bytes: u64,
}

fn symbol_contributors<'data>(file: &impl Object<'data>, sections: &[Section]) -> Contributors {
    let mut by_section = BTreeMap::<_, Vec<_>>::new();
    let available = sections
        .iter()
        .map(|section| (section.index, section))
        .collect::<BTreeMap<_, _>>();
    for symbol in file.symbols().chain(file.dynamic_symbols()) {
        let Some(section) = symbol
            .section_index()
            .and_then(|index| available.get(&index.0))
        else {
            continue;
        };
        if !matches!(
            symbol.kind(),
            SymbolKind::Text | SymbolKind::Data | SymbolKind::Tls | SymbolKind::Unknown
        ) || contribution_kind(section).is_none()
            || !symbol.is_definition()
        {
            continue;
        }
        let Some(relative) = symbol.address().checked_sub(section.address) else {
            continue;
        };
        if relative >= section.file_bytes - section.padding_bytes {
            continue;
        }
        if let Ok(name) = symbol.name()
            && !name.is_empty()
        {
            by_section.entry(section.index).or_default().push(Symbol {
                name: name.to_owned(),
                address: symbol.address(),
                bytes: symbol.size(),
            });
        }
    }
    let mut result = Contributors::default();
    for (index, symbols) in by_section {
        let section = available[&index];
        let kind = contribution_kind(section).unwrap();
        add_symbols(
            &mut result,
            kind,
            section,
            section.address + section.file_bytes - section.padding_bytes,
            symbols,
        );
    }
    result
}

fn add_symbols(
    contributors: &mut Contributors,
    kind: ContributionKind,
    section: &Section,
    end: u64,
    mut symbols: Vec<Symbol>,
) {
    symbols.sort_unstable_by(|a, b| {
        a.address
            .cmp(&b.address)
            .then_with(|| b.bytes.cmp(&a.bytes))
            .then_with(|| a.name.cmp(&b.name))
    });
    symbols.dedup_by_key(|symbol| symbol.address);
    for (i, symbol) in symbols.iter().enumerate() {
        let (bytes, extent) = if symbol.bytes != 0 {
            (symbol.bytes, Extent::Exact)
        } else {
            let next = symbols.get(i + 1).map_or(end, |next| next.address);
            (next - symbol.address, Extent::Estimated)
        };
        if bytes > 0 && bytes <= end.saturating_sub(symbol.address) {
            contributors.add(
                kind,
                section,
                symbol.name.clone(),
                symbol.address,
                bytes,
                extent,
            );
        }
    }
}

struct MapInput<'a> {
    address: u64,
    bytes: u64,
    name: &'a str,
    symbols: Vec<Symbol>,
}

impl MapInput<'_> {
    fn finish(self, result: &mut Contributors, section: &Section) {
        let Some(kind) = contribution_kind(section) else {
            return;
        };
        let end = self.address + self.bytes;
        if self.symbols.is_empty() {
            // The linker knows the contribution's size even for anonymous strings or constants.
            result.add(
                kind,
                section,
                self.name.to_owned(),
                self.address,
                self.bytes,
                Extent::Exact,
            );
        } else {
            // A zero-size map symbol provides its start, but any gap may include alignment bytes.
            add_symbols(result, kind, section, end, self.symbols);
        }
    }
}

enum MapRow<'a> {
    Output(&'a str, u64),
    Input {
        name: &'a str,
        object: &'a str,
        address: u64,
        bytes: u64,
    },
    Symbol(&'a str, u64, u64),
}

fn parse_map(contents: &str, report: &Report, top: usize) -> Result<Contributors, String> {
    let mut lines = contents.lines();
    let header = lines
        .find(|line| {
            let line = line.trim_start();
            line.starts_with("VMA ")
                || line.starts_with("Address ")
                || line == "Linker script and memory map"
        })
        .ok_or("expected an LLD or GNU ld linker map")?;
    let columns = header.split_whitespace().collect::<Vec<_>>();
    match columns.as_slice() {
        ["Address", "Size", "Align", "Out", "In", "Symbol"]
        | ["VMA", "LMA", "Size", "Align", "Out", "In", "Symbol"] => {
            let coff = columns[0] == "Address";
            let field_count = if coff { 3 } else { 4 };
            let input_col = header.find("In").unwrap();
            let symbol_col = header.find("Symbol").unwrap();
            let base = if coff { report.image_base } else { 0 };
            let rows = lines.filter_map(|line| {
                let (name, col, values) = lld_map_row(line, field_count)?;
                let address = values[0].checked_add(base)?;
                let bytes = values[field_count - 2];
                Some(if col >= symbol_col {
                    MapRow::Symbol(name, address, bytes)
                } else if col >= input_col {
                    let object = name.rsplit_once(":(").map_or(name, |(object, _)| object);
                    MapRow::Input {
                        name,
                        object,
                        address,
                        bytes,
                    }
                } else {
                    MapRow::Output(name, address)
                })
            });
            map_contributors(rows, report, top)
        }
        ["Linker", "script", "and", "memory", "map"] => {
            let mut pending = None;
            let rows = lines.filter_map(|line| gnu_map_row(line, &mut pending));
            map_contributors(rows, report, top)
        }
        _ => Err("expected an LLD or GNU ld linker map".into()),
    }
}

fn map_contributors<'a>(
    rows: impl Iterator<Item = MapRow<'a>>,
    report: &Report,
    top: usize,
) -> Result<Contributors, String> {
    let mut result = Contributors::default();
    let mut input: Option<MapInput<'_>> = None;
    let mut section: Option<&Section> = None;
    let mut recognized = false;
    let mut objects = BTreeMap::<&str, u64>::new();
    for row in rows {
        match row {
            MapRow::Output(name, address) => {
                if let (Some(input), Some(section)) = (input.take(), section) {
                    input.finish(&mut result, section);
                }
                section = report
                    .sections
                    .iter()
                    .find(|item| item.name == name && item.address == address);
                recognized |= section
                    .is_some_and(|section| section.virtual_bytes > 0 && section.file_bytes > 0);
            }
            MapRow::Input {
                name,
                object,
                address,
                bytes,
            } => {
                let Some(section) = section else { continue };
                if let Some(input) = input.take() {
                    input.finish(&mut result, section);
                }
                let limit = section.file_bytes - section.padding_bytes;
                if bytes != 0
                    && address >= section.address
                    && address
                        .checked_add(bytes)
                        .is_some_and(|end| end <= section.address.saturating_add(limit))
                {
                    input = Some(MapInput {
                        address,
                        bytes,
                        name,
                        symbols: Vec::new(),
                    });
                    *objects.entry(object).or_default() += bytes;
                }
            }
            MapRow::Symbol(name, address, bytes) => {
                if let Some(input) = input.as_mut()
                    && address >= input.address
                    && address < input.address + input.bytes
                {
                    input.symbols.push(Symbol {
                        name: name.to_owned(),
                        address,
                        bytes,
                    });
                }
            }
        }
    }
    if let (Some(input), Some(section)) = (input, section) {
        input.finish(&mut result, section);
    }
    if !recognized {
        return Err("map output sections do not match the executable".into());
    }
    result.limit(top);
    result.input_objects = objects
        .into_iter()
        .map(|(name, bytes)| InputObject {
            name: name.into(),
            bytes,
        })
        .collect();
    result
        .input_objects
        .sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    result.input_objects.truncate(top);
    Ok(result)
}

fn lld_map_row(mut line: &str, columns: usize) -> Option<(&str, usize, [u64; 4])> {
    let length = line.len();
    let mut values = [0; 4];
    for value in &mut values[..columns] {
        *value = u64::from_str_radix(take_word(&mut line)?, 16).ok()?;
    }
    let column = length - line.trim_start().len();
    let name = line.trim();
    (!name.is_empty()).then_some((name, column, values))
}

fn take_word<'a>(line: &mut &'a str) -> Option<&'a str> {
    let remaining = line.trim_start();
    let end = remaining
        .find(char::is_whitespace)
        .unwrap_or(remaining.len());
    let (word, rest) = remaining.split_at(end);
    *line = rest;
    (!word.is_empty()).then_some(word)
}

fn gnu_map_row<'a>(line: &'a str, pending: &mut Option<(&'a str, bool)>) -> Option<MapRow<'a>> {
    let mut rest = line;
    let first = take_word(&mut rest)?;
    let previous = pending.take();
    let hex = |value: &'a str| u64::from_str_radix(value.strip_prefix("0x")?, 16).ok();
    let (section, output, address) = if first.starts_with('.') {
        let output = line.starts_with('.');
        let Some(address) = take_word(&mut rest) else {
            *pending = Some((first, output));
            return None;
        };
        (first, output, hex(address)?)
    } else if let Some((name, output)) = previous {
        (name, output, hex(first)?)
    } else {
        let address = hex(first)?;
        let name = take_word(&mut rest)?;
        // Linker script expressions and assignments are not named storage.
        return rest
            .trim()
            .is_empty()
            .then_some(MapRow::Symbol(name, address, 0));
    };
    let bytes = hex(take_word(&mut rest)?)?;
    if output {
        Some(MapRow::Output(section, address))
    } else {
        let object = rest.trim();
        (!object.is_empty()).then_some(MapRow::Input {
            name: section,
            object,
            address,
            bytes,
        })
    }
}
impl Report {
    fn print(&self) {
        println!(
            "{}  {} {}  {} bytes",
            self.path.display(),
            self.format,
            self.architecture,
            self.file_bytes
        );
        println!();
        for (kind, bytes) in self.breakdown.entries() {
            println!("  {bytes:>10}  {}", kind.label());
        }
        println!();
        println!(
            "  {:>10}  {:>10}  {:>8}  Section",
            "File bytes", "Virtual", "Padding"
        );
        let mut sections = self.sections.iter().collect::<Vec<_>>();
        sections.sort_unstable_by(|a, b| {
            b.file_bytes
                .cmp(&a.file_bytes)
                .then_with(|| a.name.cmp(&b.name))
        });
        for section in sections {
            println!(
                "  {:>10}  {:>10}  {:>8}  {}",
                section.file_bytes, section.virtual_bytes, section.padding_bytes, section.name
            );
        }
        println!();
        println!("Dynamic dependencies  (import entries in this executable)");
        for (library, imported) in &self.imports.libraries {
            if self.imports.symbol_counts_available {
                println!("  {imported:>10}  {library}");
            } else {
                println!("  {:>10}  {library}", "unknown");
            }
        }
        if self.imports.unassigned_symbols != 0 {
            println!(
                "  {:>10}  Unassigned imports",
                self.imports.unassigned_symbols
            );
        }
        if self.imports.libraries.is_empty() && self.imports.unassigned_symbols == 0 {
            println!("  None");
        }
        if let Some(reference) = &self.debug_reference {
            println!("Debug reference  {reference}");
        }
        let contributors = &self.contributors;
        let source = contributors
            .map
            .as_ref()
            .map_or("executable symbols".into(), |path| {
                path.display().to_string()
            });
        println!();
        println!("Named ranges from {source}  (~ includes possible padding)");
        for (title, list, count) in [
            (
                "Functions",
                &contributors.functions,
                contributors.function_ranges,
            ),
            (
                "Constants",
                &contributors.constants,
                contributors.constant_ranges,
            ),
            ("Data", &contributors.data, contributors.data_ranges),
        ] {
            println!("  {title}  ({count} ranges)");
            for item in list {
                let marker = if item.extent == Extent::Exact {
                    ' '
                } else {
                    '~'
                };
                println!(
                    "    {marker}{:>9}  {}  {}",
                    item.bytes, item.section, item.name
                );
            }
        }
        if !contributors.input_objects.is_empty() {
            println!("  Linker inputs");
            for item in &contributors.input_objects {
                println!("    {:>10}  {}", item.bytes, item.name);
            }
        }
    }
}

#[derive(Serialize)]
struct Comparison {
    baseline: Report,
    file_bytes_delta: i128,
    breakdown_delta: BTreeMap<&'static str, i128>,
    sections_delta: BTreeMap<String, i128>,
    added_libraries: Vec<String>,
    removed_libraries: Vec<String>,
}

fn delta(current: u64, baseline: u64) -> i128 {
    i128::from(current) - i128::from(baseline)
}

impl Comparison {
    fn new(baseline: Report, current: &Report) -> Self {
        let file_bytes_delta = delta(current.file_bytes, baseline.file_bytes);
        let breakdown_delta = current
            .breakdown
            .entries()
            .into_iter()
            .zip(baseline.breakdown.entries())
            .map(|((kind, current), (_, baseline))| (kind.label(), delta(current, baseline)))
            .collect();
        let mut sections_delta = BTreeMap::new();
        for section in &current.sections {
            *sections_delta.entry(section.name.clone()).or_default() +=
                i128::from(section.file_bytes);
        }
        for section in &baseline.sections {
            *sections_delta.entry(section.name.clone()).or_default() -=
                i128::from(section.file_bytes);
        }
        let current_libs = current.imports.libraries.keys().collect::<BTreeSet<_>>();
        let baseline_libs = baseline.imports.libraries.keys().collect::<BTreeSet<_>>();
        let added_libraries = current_libs
            .difference(&baseline_libs)
            .map(|&name| name.clone())
            .collect();
        let removed_libraries = baseline_libs
            .difference(&current_libs)
            .map(|&name| name.clone())
            .collect();
        Self {
            baseline,
            file_bytes_delta,
            breakdown_delta,
            sections_delta,
            added_libraries,
            removed_libraries,
        }
    }

    fn print(&self) {
        println!();
        println!(
            "Difference from {}  {:+} bytes",
            self.baseline.path.display(),
            self.file_bytes_delta
        );
        for (label, bytes) in &self.breakdown_delta {
            if *bytes != 0 {
                println!("  {bytes:>+10}  {label}");
            }
        }
        for (section, bytes) in &self.sections_delta {
            if *bytes != 0 {
                println!("  {bytes:>+10}  {section}");
            }
        }
        for library in &self.added_libraries {
            println!("           +  {library}");
        }
        for library in &self.removed_libraries {
            println!("           -  {library}");
        }
    }
}
