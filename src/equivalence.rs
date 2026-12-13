//! Vim 9.2's equivalence classes, which `[[=x=]]` in a pattern matches, as `reg_equi_class()` in regexp.c lists them.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::LazyLock;

const EQUIVALENCE_CLASSES: &[&str] = &[
    "AÀÁÂÃÄÅĀĂĄǍǞǠǺȀȂȦȺḀẠẢẤẦẨẪẬẮẰẲẴẶ",
    "BƁɃḂḄḆ",
    "CÇĆĈĊČƇȻḈꞒ",
    "DĎĐƊḊḌḎḐḒ",
    "EÈÉÊËĒĔĖĘĚȄȆȨɆḔḖḘḚḜẸẺẼẾỀỂỄỆ",
    "FƑḞꞘ",
    "GĜĞĠĢƓǤǦǴḠꞠ",
    "HĤĦȞḢḤḦḨḪⱧ",
    "IÌÍÎÏĨĪĬĮİƗǏȈȊḬḮỈỊ",
    "JĴɈ",
    "KĶƘǨḰḲḴⱩꝀ",
    "LĹĻĽĿŁȽḶḸḺḼⱠ",
    "MḾṀṂ",
    "NÑŃŅŇǸṄṆṈṊꞤ",
    "OÒÓÔÕÖØŌŎŐƟƠǑǪǬǾȌȎȪȬȮȰṌṎṐṒỌỎỐỒỔỖỘỚỜỞỠỢ",
    "PƤṔṖⱣ",
    "QɊ",
    "RŔŖŘȐȒɌṘṚṜṞⱤꞦ",
    "SŚŜŞŠȘṠṢṤṦṨⱾꞨ",
    "TŢŤŦƬƮȚȾṪṬṮṰ",
    "UÙÚÛÜŨŪŬŮŰŲƯǓǕǗǙǛȔȖɄṲṴṶṸṺỤỦỨỪỬỮỰ",
    "VƲṼṾ",
    "WŴẀẂẄẆẈ",
    "XẊẌ",
    "YÝŶŸƳȲɎẎỲỴỶỸ",
    "ZŹŻŽƵẐẒẔⱫ",
    "aàáâãäåāăąǎǟǡǻȁȃȧᶏḁẚạảấầẩẫậắằẳẵặⱥ",
    "bƀɓᵬᶀḃḅḇ",
    "cçćĉċčƈȼḉꞓꞔ",
    "dďđɗᵭᶁᶑḋḍḏḑḓ",
    "eèéêëēĕėęěȅȇȩɇᶒḕḗḙḛḝẹẻẽếềểễệ",
    "fƒᵮᶂḟꞙ",
    "gĝğġģǥǧǵɠᶃḡꞡ",
    "hĥħȟḣḥḧḩḫẖⱨꞕ",
    "iìíîïĩīĭįǐȉȋɨᶖḭḯỉị",
    "jĵǰɉ",
    "kķƙǩᶄḱḳḵⱪꝁ",
    "lĺļľŀłƚḷḹḻḽⱡ",
    "mᵯḿṁṃ",
    "nñńņňŉǹᵰᶇṅṇṉṋꞥ",
    "oòóôõöøōŏőơǒǫǭǿȍȏȫȭȯȱɵṍṏṑṓọỏốồổỗộớờởỡợ",
    "pƥᵱᵽᶈṕṗ",
    "qɋʠ",
    "rŕŗřȑȓɍɽᵲᵳᶉṙṛṝṟꞧ",
    "sśŝşšșȿᵴᶊṡṣṥṧṩꞩ",
    "tţťŧƫƭțʈᵵṫṭṯṱẗⱦ",
    "uùúûüũūŭůűųưǔǖǘǚǜȕȗʉᵾᶙṳṵṷṹṻụủứừửữự",
    "vʋᶌṽṿ",
    "wŵẁẃẅẇẉẘ",
    "xẋẍ",
    "yýÿŷƴȳɏẏẙỳỵỷỹ",
    "zźżžƶᵶᶎẑẓẕⱬ",
];

static EQUIVALENTS: LazyLock<HashMap<char, &'static str>> = LazyLock::new(|| {
    EQUIVALENCE_CLASSES
        .iter()
        .flat_map(|&members| members.chars().map(move |member| (member, members)))
        .collect()
});

/// The characters `[[=ch=]]` matches: the whole class `ch` belongs to, or `ch` alone.
pub fn equivalents(ch: char) -> Cow<'static, str> {
    EQUIVALENTS.get(&ch).map_or_else(
        || Cow::Owned(ch.to_string()),
        |&members| Cow::Borrowed(members),
    )
}
