//! Localised folder names and suffix lists used by Google Takeout exports.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const ALL_PHOTOS: &str = "ALL_PHOTOS";
/// `--limit-filesize` threshold.
pub const MAX_FILE_SIZE: u64 = 64 * 1024 * 1024;

/// Regex alternation of the localised "Photos from" year-folder prefixes.
pub const PHOTOS_FROM: &str = "Photos from|Fotos del|Fotos de|Fotos von|Foto da|Foto_s van|תמונות משנת";

/// Archive / trash / locked folders in every language Takeout is known to use.
pub const SPECIAL_FOLDERS: &[&str] = &[
    "locked folder",
    "carpeta privada",
    "archive",
    "trash",
    "archivo",
    "papelera",
    "arquivo",
    "arquivar",
    "lixeira",
    "lixo",
    "archivio",
    "cestino",
    "archiver",
    "corbeille",
    "archiv",
    "archivieren",
    "papierkorb",
    "archief",
    "archiveren",
    "prullenbak",
    "архив",
    "корзина",
    "archiwum",
    "אשפה",
    "ארכיון",
    "סרטונים שלא הצלחנו לעבד",
    "kosz",
    "档案",
    "回收站",
    "アーカイブ",
    "ゴミ箱",
    "arxiu",
    "paperera",
];

pub const UNTITLED_ALBUMS: &[&str] = &[
    "untitled",
    "unknown",
    "desconocido",
    "sin título",
    "desconhecido",
    "sem título",
    "sconosciuto",
    "senza nome",
    "inconnu",
    "sans titre",
    "unbenannt",
    "ohne titel",
    "onbekend",
    "naamloos",
    "неизвестный",
    "без названия",
    "nieznany",
    "bez tytułu",
    "אלבום ללא שם",
    "未知",
    "无标题",
    "不明",
    "無題",
    "desconegut",
    "sense títol",
];

/// Suffixes Google appends to edited or generated versions (lowercase).
pub const EXTRA_SUFFIXES: &[&str] = &[
    "-effects",
    "-motion",
    "-animation",
    "-smile",
    "-collage",
    "-mix",
    "-edited",
    "-edytowane",
    "-bearbeitet",
    "-bewerkt",
    "-編集済み",
    "-编辑",
    "-modificato",
    "-modifié",
    "-ha editado",
    "-editada",
    "-editado",
    "-editat",
];
