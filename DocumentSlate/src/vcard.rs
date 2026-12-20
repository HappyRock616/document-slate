//! Business cards to contact cards (vCard 3.0, `.vcf`), offline.
//!
//! The scanner reads the card's text (lines with their sizes, see `slate_pdf::scan_card`);
//! [`parse`] sorts the lines into a name, a job title, a company, phone numbers, e-mail
//! addresses, web sites and an address, by their shape (an `@`, a run of digits, a street word)
//! and their size (the name is usually the biggest line). Nothing is guessed away: a line that
//! fits nowhere goes into the note. A barcode on the card ([`Contact::apply_barcode`]) fills in
//! what it carries (a web site, or a whole contact), and a two-sided card becomes one contact
//! ([`Contact::merge`]). [`Contact::to_vcard`] writes the file.

use slate_barcode::Payload;

/// What kind of phone number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PhoneKind {
    Mobile,
    Work,
    Fax,
}

impl PhoneKind {
    pub const ALL: [PhoneKind; 3] = [PhoneKind::Mobile, PhoneKind::Work, PhoneKind::Fax];

    pub fn label(self) -> &'static str {
        match self {
            PhoneKind::Mobile => "Mobile",
            PhoneKind::Work => "Work phone",
            PhoneKind::Fax => "Fax",
        }
    }

    fn vcard_type(self) -> &'static str {
        match self {
            PhoneKind::Mobile => "CELL",
            PhoneKind::Work => "WORK,VOICE",
            PhoneKind::Fax => "WORK,FAX",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Phone {
    pub kind: PhoneKind,
    pub number: String,
}

/// One contact, as read from a card (every field editable before saving).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contact {
    /// The full name as printed ("Dr. Alex Smith").
    pub name: String,
    pub title: String,
    pub org: String,
    pub phones: Vec<Phone>,
    pub emails: Vec<String>,
    pub urls: Vec<String>,
    /// The address, one printed line per line.
    pub address: String,
    pub note: String,
    /// A JPEG of the card (the contact's photo).
    pub photo: Option<Vec<u8>>,
}

/// Sort a card's text lines (text, font size; top to bottom) into a contact.
pub fn parse(lines: &[(String, f64)]) -> Contact {
    let mut c = Contact::default();
    // 1. E-mail, web, phone: recognized by their shape, wherever they are; what is left of each
    //    line is sorted in step 2.
    let mut rest: Vec<(String, f64)> = Vec::new();
    for (n, (text, size)) in lines.iter().enumerate() {
        let text = mend_web(text);
        let mut words: Vec<&str> = Vec::new();
        for raw in text.split_whitespace() {
            let tok = strip_label(raw);
            if let Some(mut e) = as_email(tok) {
                // The recognizer often reads the dot in "jordan.rivera@" as a space: a lower-case
                // word just before the address that the card also prints elsewhere (in the name)
                // is the first part of it.
                let elsewhere = |w: &str| lines.iter().enumerate().any(|(m, (t, _))| m != n && t.split_whitespace().any(|x| letters(x).eq_ignore_ascii_case(w)));
                if let Some(prev) = words.last().copied().filter(|p| p.len() > 1 && p.chars().all(|c| c.is_ascii_lowercase()) && !LABELS.contains(p) && elsewhere(p)) {
                    words.pop();
                    e = format!("{prev}.{e}");
                }
                push_new(&mut c.emails, e, |a, b| a.eq_ignore_ascii_case(b));
            } else if let Some(u) = as_url(tok) {
                push_new(&mut c.urls, u, |a, b| url_key(a) == url_key(b));
            } else {
                words.push(raw);
            }
        }
        let mut left = words.join(" ");
        for p in take_phones(&mut left) {
            if !c.phones.iter().any(|q| digits(&q.number) == digits(&p.number)) {
                c.phones.push(p);
            }
        }
        let left = clean_rest(&left);
        if !left.is_empty() {
            rest.push((left, *size));
        }
    }

    // 2. The address: a street line (a number and a street word) and a postal line (city and
    //    postal code), with what lies between them.
    let is_addr: Vec<bool> = rest.iter().map(|(t, _)| is_street(t) || postal_line(t).is_some() || is_po_box(t)).collect();
    let mut addr_lines = Vec::new();
    let mut used = vec![false; rest.len()];
    if let (Some(first), Some(last)) = (is_addr.iter().position(|&a| a), is_addr.iter().rposition(|&a| a)) {
        // A country on the line after the postal line belongs to the address too.
        let last = if rest.get(last + 1).is_some_and(|(t, _)| is_country(t)) { last + 1 } else { last };
        if last - first <= 3 {
            for i in first..=last {
                addr_lines.push(rest[i].0.clone());
                used[i] = true;
            }
        }
    }
    c.address = addr_lines.join("\n");

    // 3. The name: the biggest line that looks like a person's name (two to four capitalized
    //    words, no digits), above all one the e-mail address spells.
    let locals: Vec<String> = c.emails.iter().filter_map(|e| e.split('@').next()).map(|l| l.to_lowercase()).collect();
    let mut best: Option<(usize, f64)> = None;
    for (i, (t, size)) in rest.iter().enumerate() {
        if used[i] || !looks_like_name(t) || has_word(t, TITLE_WORDS) || has_word(t, ORG_WORDS) {
            continue;
        }
        let words: Vec<String> = t.split_whitespace().map(|w| letters(w).to_lowercase()).filter(|w| w.len() > 1).collect();
        let n = t.split_whitespace().count();
        let mut score = *size;
        if (2..=3).contains(&n) {
            score += 3.0;
        }
        if words.iter().any(|w| locals.iter().any(|l| l.contains(w.as_str()))) {
            score += 20.0;
        }
        if best.is_none_or(|(_, s)| score > s) {
            best = Some((i, score));
        }
    }
    if let Some((i, _)) = best {
        c.name = title_case_if_caps(&rest[i].0);
        used[i] = true;
    }

    // 4. Job title and company by their words; the company also by the e-mail or web domain.
    let domains: Vec<String> = c.emails.iter().filter_map(|e| e.split('@').nth(1)).chain(c.urls.iter().map(|u| host(u))).flat_map(domain_stems).collect();
    let mut titles = Vec::new();
    for (i, (t, _)) in rest.iter().enumerate() {
        if !used[i] && has_word(t, TITLE_WORDS) {
            titles.push(t.clone());
            used[i] = true;
        }
    }
    c.title = titles.join(", ");
    let org_at = (0..rest.len()).find(|&i| !used[i] && has_word(&rest[i].0, ORG_WORDS)).or_else(|| {
        (0..rest.len()).find(|&i| {
            let squashed = letters(&rest[i].0).to_lowercase();
            !used[i] && squashed.len() >= 3 && domains.iter().any(|d| squashed.contains(d.as_str()) || (squashed.len() >= 4 && d.contains(squashed.as_str())))
        })
    });
    if let Some(i) = org_at {
        c.org = rest[i].0.clone();
        used[i] = true;
    } else if let Some((i, _)) = best {
        // No company word: a big line other than the name (a logo's text) is likely it.
        let name_size = rest[i].1;
        if let Some(j) = (0..rest.len()).filter(|&j| !used[j] && rest[j].1 >= 0.9 * name_size).max_by(|&a, &b| rest[a].1.total_cmp(&rest[b].1)) {
            c.org = rest[j].0.clone();
            used[j] = true;
        }
    }
    // Still none: the one line left in capitalized words (no digits) is the company; with
    // several, it can't be told from a slogan.
    if c.org.is_empty()
        && let [i] = (0..rest.len()).filter(|&i| !used[i] && looks_like_name(&rest[i].0)).collect::<Vec<_>>()[..]
    {
        c.org = rest[i].0.clone();
        used[i] = true;
    }

    // The e-mail's domain is usually the web site's: one the recognizer cut short or misread
    // by a letter or two ("acme.co" for "acme.com") is put right.
    let sites: Vec<String> = c.urls.iter().map(|u| host(u).trim_start_matches("www.").to_lowercase()).collect();
    for e in &mut c.emails {
        if let Some((local, domain)) = e.split_once('@')
            && let Some(site) = sites.iter().find(|s| s.as_str() != domain && s.len() >= 8 && (s.starts_with(domain) || edit_distance(s, domain) <= 2))
        {
            *e = format!("{local}@{site}");
        }
    }

    // 5. Everything else (a slogan, opening hours) is kept in the note.
    c.note = rest.iter().zip(&used).filter(|(_, u)| !**u).map(|((t, _), _)| t.as_str()).collect::<Vec<_>>().join("\n");
    c
}

impl Contact {
    pub fn is_empty(&self) -> bool {
        self.name.is_empty() && self.org.is_empty() && self.phones.is_empty() && self.emails.is_empty() && self.urls.is_empty() && self.address.is_empty()
    }

    /// What a barcode on the card says: a web address becomes the web site (first); a contact
    /// barcode (vCard, MECARD) is exact where the text recognition guessed, so its values win.
    pub fn apply_barcode(&mut self, p: &Payload) {
        match p {
            Payload::Url(u) => {
                self.urls.retain(|x| url_key(x) != url_key(u));
                self.urls.insert(0, u.clone());
            }
            Payload::Email { to, .. } => push_new(&mut self.emails, to.clone(), |a, b| a.eq_ignore_ascii_case(b)),
            Payload::Phone(n) => self.add_phone(PhoneKind::Work, n),
            Payload::Contact { name, phone, email, org, address, url, note } => {
                let set = |field: &mut String, v: &str| {
                    if !v.trim().is_empty() {
                        *field = v.trim().to_owned();
                    }
                };
                set(&mut self.name, name);
                set(&mut self.org, org);
                set(&mut self.address, address);
                if !phone.trim().is_empty() {
                    self.add_phone(PhoneKind::Work, phone);
                }
                if !email.trim().is_empty() {
                    push_new(&mut self.emails, email.trim().to_owned(), |a, b| a.eq_ignore_ascii_case(b));
                }
                if !url.trim().is_empty() {
                    self.apply_barcode(&Payload::Url(url.trim().to_owned()));
                }
                if !note.trim().is_empty() && !self.note.contains(note.trim()) {
                    self.note = [self.note.as_str(), note.trim()].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n");
                }
            }
            _ => {}
        }
    }

    /// Add a phone number unless the contact has it already (same digits).
    pub fn add_phone(&mut self, kind: PhoneKind, number: &str) {
        let number = number.trim();
        if !number.is_empty() && !self.phones.iter().any(|p| digits(&p.number) == digits(number)) {
            self.phones.push(Phone { kind, number: number.to_owned() });
        }
    }

    /// The other side of the same card: fills what this side lacks, adds what it doesn't have.
    pub fn merge(&mut self, other: Contact) {
        let fill = |a: &mut String, b: String| {
            if a.trim().is_empty() {
                *a = b;
            }
        };
        fill(&mut self.name, other.name);
        fill(&mut self.title, other.title);
        fill(&mut self.org, other.org);
        fill(&mut self.address, other.address);
        for p in other.phones {
            self.add_phone(p.kind, &p.number);
        }
        for e in other.emails {
            push_new(&mut self.emails, e, |a, b| a.eq_ignore_ascii_case(b));
        }
        for u in other.urls {
            push_new(&mut self.urls, u, |a, b| url_key(a) == url_key(b));
        }
        if !other.note.is_empty() && !self.note.contains(&other.note) {
            self.note = if self.note.is_empty() { other.note } else { format!("{}\n{}", self.note, other.note) };
        }
        if self.photo.is_none() {
            self.photo = other.photo;
        }
    }

    /// The name to show and to file the contact under.
    pub fn display_name(&self) -> &str {
        [&self.name, &self.org].into_iter().map(|s| s.trim()).find(|s| !s.is_empty()).unwrap_or("Business card")
    }

    /// The contact as a vCard 3.0 file (CRLF line ends, long lines folded at 75 octets).
    pub fn to_vcard(&self) -> String {
        let mut out = String::new();
        let mut line = |s: String| fold_into(&mut out, &s);
        line("BEGIN:VCARD".into());
        line("VERSION:3.0".into());
        let (family, given, middle, prefix, suffix) = split_name(self.name.trim());
        line(format!("N:{};{};{};{};{}", esc(&family), esc(&given), esc(&middle), esc(&prefix), esc(&suffix)));
        line(format!("FN:{}", esc(self.display_name())));
        if !self.org.trim().is_empty() {
            line(format!("ORG:{}", esc(self.org.trim())));
        }
        if !self.title.trim().is_empty() {
            line(format!("TITLE:{}", esc(self.title.trim())));
        }
        for p in self.phones.iter().filter(|p| !p.number.trim().is_empty()) {
            line(format!("TEL;TYPE={}:{}", p.kind.vcard_type(), esc(p.number.trim())));
        }
        for e in self.emails.iter().map(|e| e.trim()).filter(|e| !e.is_empty()) {
            line(format!("EMAIL;TYPE=INTERNET,WORK:{}", esc(e)));
        }
        for u in self.urls.iter().map(|u| u.trim()).filter(|u| !u.is_empty()) {
            line(format!("URL:{}", esc(u)));
        }
        let address = self.address.trim();
        if !address.is_empty() {
            let a = split_address(address);
            line(format!("ADR;TYPE=WORK:;;{};{};{};{};{}", esc(&a.street), esc(&a.city), esc(&a.region), esc(&a.postal), esc(&a.country)));
            line(format!("LABEL;TYPE=WORK:{}", esc(address)));
        }
        if !self.note.trim().is_empty() {
            line(format!("NOTE:{}", esc(self.note.trim())));
        }
        if let Some(jpeg) = &self.photo {
            line(format!("PHOTO;ENCODING=b;TYPE=JPEG:{}", base64(jpeg)));
        }
        line("END:VCARD".into());
        out
    }
}

/// Words of job titles (lower case).
const TITLE_WORDS: &[&str] = &[
    "manager", "director", "engineer", "ceo", "cto", "cfo", "coo", "cio", "cmo", "founder", "co-founder", "cofounder", "president", "vice", "vp", "owner",
    "partner", "consultant", "specialist", "officer", "head", "lead", "developer", "designer", "analyst", "architect", "assistant", "attorney", "lawyer",
    "agent", "realtor", "broker", "advisor", "adviser", "coordinator", "administrator", "executive", "chief", "senior", "associate", "representative",
    "technician", "supervisor", "principal", "accountant", "counsel", "editor", "producer", "photographer", "therapist", "physician", "dentist", "nurse",
    "professor", "lecturer", "researcher", "scientist", "chairman", "chair", "secretary", "treasurer", "intern", "sales", "marketing", "support",
    "geschäftsführer", "geschäftsführerin", "leiter", "leiterin", "inhaber", "inhaberin", "directeur", "directrice", "gérant", "ingénieur",
];

/// Words of company names (lower case, without a final dot).
const ORG_WORDS: &[&str] = &[
    "inc", "llc", "ltd", "limited", "corp", "corporation", "company", "co", "group", "gmbh", "ag", "kg", "se", "sa", "sas", "sarl", "srl", "spa", "bv", "nv",
    "plc", "llp", "lp", "pty", "pc", "pllc", "associates", "solutions", "services", "consulting", "technologies", "technology", "systems", "labs",
    "studio", "studios", "industries", "enterprises", "holdings", "partners", "agency", "bank", "university", "institute", "foundation", "clinic",
    "hospital", "law", "firm", "realty", "media", "software", "design", "ventures", "capital", "international", "global",
];

/// Words of street names (lower case, without a final dot).
const STREET_WORDS: &[&str] = &[
    "street", "st", "avenue", "ave", "av", "road", "rd", "boulevard", "blvd", "drive", "dr", "lane", "ln", "way", "court", "ct", "place", "pl", "suite",
    "ste", "floor", "fl", "unit", "building", "bldg", "highway", "hwy", "parkway", "pkwy", "square", "sq", "plaza", "circle", "cir", "terrace", "ter",
    "trail", "trl", "rue", "via", "calle", "plein", "allee", "platz", "weg", "gasse", "ring", "damm", "ufer",
];

/// Endings of German and Dutch street names ("Hauptstraße", "Kerkstraat").
const STREET_ENDINGS: &[&str] = &["straße", "strasse", "str", "weg", "platz", "allee", "gasse", "straat", "laan", "gracht", "ring", "damm"];

const COUNTRIES: &[&str] = &[
    "usa", "u.s.a.", "united states", "united states of america", "canada", "uk", "united kingdom", "england", "scotland", "ireland", "germany", "deutschland",
    "france", "netherlands", "the netherlands", "nederland", "belgium", "belgië", "belgique", "austria", "österreich", "switzerland", "schweiz", "suisse",
    "italy", "italia", "spain", "españa", "portugal", "denmark", "sweden", "norway", "finland", "poland", "australia", "new zealand", "luxembourg",
];

/// US state and territory codes (for "Springfield, IL 62704").
const STATES: &[&str] = &[
    "AL", "AK", "AZ", "AR", "CA", "CO", "CT", "DE", "DC", "FL", "GA", "HI", "ID", "IL", "IN", "IA", "KS", "KY", "LA", "ME", "MD", "MA", "MI", "MN", "MS",
    "MO", "MT", "NE", "NV", "NH", "NJ", "NM", "NY", "NC", "ND", "OH", "OK", "OR", "PA", "RI", "SC", "SD", "TN", "TX", "UT", "VT", "VA", "WA", "WV", "WI",
    "WY", "PR", "AB", "BC", "MB", "NB", "NL", "NS", "ON", "PE", "QC", "SK",
];

const TLDS: &[&str] = &[
    "com", "net", "org", "io", "co", "us", "uk", "de", "fr", "eu", "nl", "be", "at", "ch", "it", "es", "pt", "dk", "se", "no", "fi", "pl", "ie", "lu",
    "info", "biz", "dev", "app", "ca", "au", "nz", "me", "tv", "ai", "gov", "edu", "law", "studio", "design", "tech", "online", "shop", "store",
];

/// Labels printed before a value ("T:", "Email", "Web:"): dropped from what is left of a line.
const LABELS: &[&str] = &[
    "e", "email", "e-mail", "mail", "w", "web", "website", "url", "www", "t", "tel", "phone", "ph", "p", "m", "mob", "mobile", "cell", "c", "f", "fax",
    "o", "office", "d", "direct", "a", "addr", "address",
];

/// The kind of phone number a label before it says.
fn kind_of_label(label: &str) -> Option<PhoneKind> {
    Some(match label {
        "fax" | "f" | "telefax" | "fx" => PhoneKind::Fax,
        "mobile" | "mob" | "cell" | "cellular" | "m" | "c" | "handy" | "mobil" | "gsm" | "portable" | "port" => PhoneKind::Mobile,
        "tel" | "t" | "phone" | "ph" | "p" | "office" | "o" | "work" | "w" | "direct" | "d" | "dir" | "main" | "telefon" | "téléphone" | "tél" | "fon" => {
            PhoneKind::Work
        }
        _ => return None,
    })
}

/// Take the phone numbers out of `line` (with their labels), leaving the rest.
fn take_phones(line: &mut String) -> Vec<Phone> {
    let chars: Vec<char> = line.chars().collect();
    let mut found = Vec::new();
    let mut keep = vec![true; chars.len()];
    let mut i = 0;
    while i < chars.len() {
        let starts = chars[i].is_ascii_digit() || ((chars[i] == '+' || chars[i] == '(') && chars.get(i + 1).is_some_and(|c| c.is_ascii_digit()));
        // Not the middle of a word ("A1234567") or of a longer number.
        let after_word = i > 0 && chars[i - 1].is_alphanumeric();
        if !starts || after_word {
            i += 1;
            continue;
        }
        let mut j = i;
        while j < chars.len() && (chars[j].is_ascii_digit() || " +()-./\u{2013}\u{00a0}".contains(chars[j])) {
            j += 1;
        }
        // Trim what can't end a number.
        let mut end = j;
        while end > i && !(chars[end - 1].is_ascii_digit() || chars[end - 1] == ')') {
            end -= 1;
        }
        let span: String = chars[i..end].iter().collect();
        let n = span.chars().filter(|c| c.is_ascii_digit()).count();
        if (7..=15).contains(&n) && !(j < chars.len() && chars[j].is_alphabetic() && end == j) {
            // The label: the word just before ("T:", "Fax", "Mobile").
            let mut k = i;
            while k > 0 && (chars[k - 1] == ' ' || chars[k - 1] == ':' || chars[k - 1] == '.') {
                k -= 1;
            }
            let mut s = k;
            while s > 0 && chars[s - 1].is_alphabetic() {
                s -= 1;
            }
            let label: String = chars[s..k].iter().collect::<String>().to_lowercase();
            let kind = kind_of_label(&label);
            let from = if kind.is_some() { s } else { i };
            keep[from..end].iter_mut().for_each(|k| *k = false);
            found.push(Phone { kind: kind.unwrap_or(PhoneKind::Work), number: span.trim().to_owned() });
            i = end;
        } else {
            i = j.max(i + 1);
        }
    }
    *line = chars.iter().zip(&keep).filter(|(_, k)| **k).map(|(c, _)| *c).collect();
    found
}

/// A token without a label before it ("E:", "Web:") and without wrapping punctuation.
fn strip_label(tok: &str) -> &str {
    let mut t = tok;
    if let Some((label, value)) = t.split_once(':') {
        let l = label.to_lowercase();
        if LABELS.contains(&l.as_str()) && !value.is_empty() && !value.starts_with("//") {
            t = value;
        }
    }
    t.trim_matches(|c: char| "<>()[]{},;|\"'".contains(c) || c == '\u{2022}' || c == '\u{00b7}').trim_end_matches('.')
}

fn as_email(tok: &str) -> Option<String> {
    let t = tok.strip_prefix("mailto:").unwrap_or(tok);
    let (local, domain) = t.split_once('@')?;
    // A "t" in a thin font is often read as ":".
    let domain = &domain.replace(':', "t");
    let ok_local = !local.is_empty() && local.chars().all(|c| c.is_alphanumeric() || "._%+-'".contains(c));
    let ok_domain = domain.contains('.') && !domain.starts_with('.') && !domain.ends_with('.') && domain.chars().all(|c| c.is_alphanumeric() || c == '.' || c == '-');
    (ok_local && ok_domain).then(|| format!("{local}@{}", domain.to_lowercase()))
}

fn as_url(tok: &str) -> Option<String> {
    let lower = tok.to_lowercase();
    if tok.contains('@') {
        return None;
    }
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return (lower.len() > 10).then(|| tok.to_owned());
    }
    let host = lower.split('/').next().unwrap_or("");
    let labels: Vec<&str> = host.split('.').collect();
    let tld = labels.last().copied().unwrap_or("");
    let plausible = labels.len() >= 2
        && labels.iter().all(|l| !l.is_empty() && l.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        && (lower.starts_with("www.") || TLDS.contains(&tld))
        && labels[labels.len() - 2].chars().any(|c| c.is_ascii_alphabetic());
    plausible.then(|| format!("https://{}", tok.trim_end_matches('/')))
}

/// A line with a web address the recognizer broke put back together: "www magswitch com" (dots
/// read as spaces) and "WW wacme.com" (one dot lost, the "www" split) become "www.….com".
fn mend_web(line: &str) -> String {
    let toks: Vec<&str> = line.split_whitespace().collect();
    let w_only = |t: &str| {
        let core = t.trim_end_matches('.');
        !core.is_empty() && core.len() <= 3 && core.chars().all(|c| matches!(c, 'w' | 'W'))
    };
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < toks.len() {
        // A run of tokens made of w's only, at most three w's in all.
        let mut j = i;
        let mut ws = 0;
        while j < toks.len() && w_only(toks[j]) && ws + toks[j].trim_end_matches('.').len() <= 3 {
            ws += toks[j].trim_end_matches('.').len();
            j += 1;
        }
        if j > i && j < toks.len() {
            let next = toks[j];
            let lead = next.chars().take_while(|c| matches!(c, 'w' | 'W')).count();
            // "WW" + "wacme.com": the missing w's start the next token.
            if next.contains('.') && ws < 3 && lead >= 3 - ws {
                out.push(format!("www.{}", next[3 - ws..].trim_start_matches('.')));
                i = j + 1;
                continue;
            }
            // "www" + "acme" (+ "corp") + "com": the dots were read as spaces.
            if ws == 3 {
                let parts: Vec<&str> = toks[j..].iter().take(3).copied().take_while(|t| t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')).collect();
                if let Some(k) = (1..parts.len()).rev().find(|&k| TLDS.contains(&parts[k].to_lowercase().as_str())) {
                    out.push(format!("www.{}", parts[..=k].join(".")));
                    i = j + k + 1;
                    continue;
                }
            }
        }
        out.push(toks[i].to_owned());
        i += 1;
    }
    out.join(" ")
}

/// Edits (insert, delete, change one letter) between two short strings.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.iter().enumerate() {
        let mut prev = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cur = row[j + 1];
            row[j + 1] = (prev + usize::from(ca != cb)).min(row[j] + 1).min(cur + 1);
            prev = cur;
        }
    }
    row[b.len()]
}

/// A web address compared without its scheme, "www." and a final slash.
fn url_key(u: &str) -> String {
    let l = u.to_lowercase();
    let l = l.trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("www.");
    l.trim_end_matches('/').to_owned()
}

fn host(u: &str) -> &str {
    let l = u.split("://").nth(1).unwrap_or(u);
    l.split('/').next().unwrap_or(l)
}

/// The names in a domain that may be the company's ("acmewidgets" for "www.acme-widgets.co.uk":
/// letters only, lower case): none for webmail domains.
fn domain_stems(domain: &str) -> Vec<String> {
    let d = domain.to_lowercase();
    let parts: Vec<&str> = d.split('.').collect();
    let common = ["www", "mail", "gmail", "googlemail", "yahoo", "hotmail", "outlook", "live", "icloud", "me", "aol", "proton", "protonmail", "gmx", "web", "msn", "comcast", "co", "com", "org", "net", "ac", "gov"];
    if parts.iter().any(|p| ["gmail", "googlemail", "yahoo", "hotmail", "outlook", "icloud", "aol", "proton", "protonmail", "gmx", "msn", "comcast"].contains(p)) {
        return Vec::new();
    }
    let n = parts.len().saturating_sub(1); // not the top-level domain
    parts[..n].iter().map(|p| letters(p)).filter(|s| s.len() >= 3 && !common.contains(&s.as_str())).collect()
}

fn digits(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit()).collect()
}

fn letters(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).collect()
}

fn push_new(list: &mut Vec<String>, v: String, same: impl Fn(&str, &str) -> bool) {
    if !list.iter().any(|x| same(x, &v)) {
        list.push(v);
    }
}

/// What's left of a line: separators and lone labels dropped.
fn clean_rest(s: &str) -> String {
    let sep = |c: char| c.is_whitespace() || "|\u{2022}\u{00b7}/,;:-\u{2013}\u{2014}".contains(c);
    let mut words: Vec<&str> = s.split_whitespace().filter(|w| !w.chars().all(sep)).collect();
    let is_label = |w: &str| LABELS.contains(&w.trim_end_matches([':', '.']).to_lowercase().as_str()) && w.chars().count() <= 8;
    while words.first().is_some_and(|w| is_label(w)) {
        words.remove(0);
    }
    while words.last().is_some_and(|w| is_label(w) && w.ends_with([':', '.'])) {
        words.pop();
    }
    words.join(" ").trim_matches(sep).to_owned()
}

/// Whether one of the line's words (lower case, without a final dot) is in `list`.
fn has_word(line: &str, list: &[&str]) -> bool {
    line.split(|c: char| c.is_whitespace() || c == ',' || c == '/' || c == '&' || c == '|')
        .map(|w| w.trim_matches(|c: char| !c.is_alphanumeric() && c != '-').to_lowercase())
        .any(|w| !w.is_empty() && list.contains(&w.trim_end_matches('.')))
}

fn is_street(line: &str) -> bool {
    if !line.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    line.split_whitespace().any(|w| {
        let w = w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        STREET_WORDS.contains(&w.as_str()) || STREET_ENDINGS.iter().any(|e| w.len() > e.len() + 2 && w.ends_with(e))
    })
}

fn is_po_box(line: &str) -> bool {
    let l = line.to_lowercase().replace('.', "");
    (l.starts_with("po box") || l.starts_with("p o box") || l.starts_with("postfach")) && l.chars().any(|c| c.is_ascii_digit())
}

fn is_country(line: &str) -> bool {
    COUNTRIES.contains(&line.trim().trim_end_matches('.').to_lowercase().as_str())
}

/// A city line with its postal code: (city, region, postal code). "Springfield, IL 62704",
/// "10115 Berlin", "D-10115 Berlin", "Austin TX 78701-1234".
fn postal_line(line: &str) -> Option<(String, String, String)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let is_zip = |w: &str| {
        let w = w.trim_end_matches(',');
        let (a, b) = w.split_once('-').unwrap_or((w, ""));
        a.len() == 5 && a.chars().all(|c| c.is_ascii_digit()) && (b.is_empty() || (b.len() == 4 && b.chars().all(|c| c.is_ascii_digit())))
    };
    // US / Canada: "... City, ST 12345".
    if words.len() >= 3 && is_zip(words[words.len() - 1]) {
        let st = words[words.len() - 2].trim_end_matches(',');
        if STATES.contains(&st) {
            let city = words[..words.len() - 2].join(" ").trim_end_matches(',').to_owned();
            if city.chars().any(|c| c.is_alphabetic()) && !city.chars().any(|c| c.is_ascii_digit()) {
                return Some((city, st.to_owned(), words[words.len() - 1].trim_end_matches(',').to_owned()));
            }
        }
    }
    // Europe: "10115 Berlin", "D-10115 Berlin", "1010 Wien".
    if words.len() >= 2 {
        let code = words[0];
        let num = code.rsplit_once('-').map_or(code, |(p, n)| if p.len() <= 2 && p.chars().all(|c| c.is_ascii_uppercase()) { n } else { "" });
        let city = words[1..].join(" ");
        if (4..=5).contains(&num.len())
            && num.chars().all(|c| c.is_ascii_digit())
            && city.chars().next().is_some_and(|c| c.is_uppercase())
            && !city.chars().any(|c| c.is_ascii_digit())
            && !has_word(&city, STREET_WORDS)
        {
            return Some((city, String::new(), code.to_owned()));
        }
    }
    None
}

/// Two to four words (letters, dots, hyphens, apostrophes), each starting with a capital, or
/// all in capitals.
fn looks_like_name(line: &str) -> bool {
    let words: Vec<&str> = line.split_whitespace().collect();
    if !(2..=4).contains(&words.len()) || line.chars().any(|c| c.is_ascii_digit()) {
        return false;
    }
    words.iter().all(|w| {
        let w = w.trim_end_matches(',');
        w.chars().all(|c| c.is_alphabetic() || ".'-\u{2019}".contains(c)) && w.chars().next().is_some_and(|c| c.is_uppercase())
    })
}

/// "ALEX SMITH" → "Alex Smith"; names printed in mixed case stay as they are.
fn title_case_if_caps(s: &str) -> String {
    if s.chars().any(|c| c.is_lowercase()) {
        return s.to_owned();
    }
    s.split(' ')
        .map(|w| {
            let mut out = String::new();
            let mut start = true;
            for c in w.chars() {
                if start {
                    out.extend(c.to_uppercase());
                } else {
                    out.extend(c.to_lowercase());
                }
                start = "-'\u{2019}".contains(c);
            }
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

const PREFIXES: &[&str] = &["dr", "mr", "mrs", "ms", "miss", "mx", "prof", "sir", "herr", "frau", "mme", "m"];
const SUFFIXES: &[&str] = &["jr", "sr", "ii", "iii", "iv", "phd", "ph.d", "md", "m.d", "mba", "esq", "cpa", "dds", "rn", "pe", "msc", "bsc"];

/// (family, given, middle, prefix, suffix) of a full name.
fn split_name(name: &str) -> (String, String, String, String, String) {
    let bare = |w: &str| w.trim_end_matches(['.', ',']).to_lowercase();
    let (main, mut suffix) = match name.split_once(',') {
        Some((a, b)) if b.split_whitespace().all(|w| SUFFIXES.contains(&bare(w).as_str())) && !b.trim().is_empty() => (a.to_owned(), b.trim().to_owned()),
        // "Smith, Alex": family name first.
        Some((a, b)) if !b.trim().is_empty() && !a.trim().contains(' ') => (format!("{} {}", b.trim(), a.trim()), String::new()),
        _ => (name.to_owned(), String::new()),
    };
    let mut words: Vec<&str> = main.split_whitespace().collect();
    let mut prefix = Vec::new();
    while words.len() > 1 && PREFIXES.contains(&bare(words[0]).as_str()) {
        prefix.push(words.remove(0));
    }
    let mut suf = Vec::new();
    while words.len() > 1 && SUFFIXES.contains(&bare(words[words.len() - 1]).as_str()) {
        suf.insert(0, words.pop().unwrap_or_default());
    }
    if !suf.is_empty() {
        suffix = [suf.join(" "), suffix].iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    }
    let (given, middle, family) = match words.as_slice() {
        [] => (String::new(), String::new(), String::new()),
        [one] => (one.to_string(), String::new(), String::new()),
        [first, mid @ .., last] => (first.to_string(), mid.join(" "), last.to_string()),
    };
    (family, given, middle, prefix.join(" "), suffix)
}

struct Address {
    street: String,
    city: String,
    region: String,
    postal: String,
    country: String,
}

fn split_address(address: &str) -> Address {
    let mut lines: Vec<&str> = address.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    let mut a = Address { street: String::new(), city: String::new(), region: String::new(), postal: String::new(), country: String::new() };
    if lines.last().is_some_and(|l| is_country(l)) {
        a.country = lines.pop().unwrap_or_default().to_owned();
    }
    if let Some((city, region, postal)) = lines.last().and_then(|l| postal_line(l)) {
        (a.city, a.region, a.postal) = (city, region, postal);
        lines.pop();
    }
    a.street = lines.join(", ");
    a
}

/// A vCard text value: backslash, comma, semicolon and line breaks escaped.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            ',' => out.push_str("\\,"),
            ';' => out.push_str("\\;"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            c => out.push(c),
        }
    }
    out
}

/// Write one content line, folded so no line is longer than 75 octets (a continuation line
/// starts with a space), never inside a UTF-8 character; CRLF line ends.
fn fold_into(out: &mut String, line: &str) {
    let mut used = 0;
    for c in line.chars() {
        let n = c.len_utf8();
        if used + n > 75 {
            out.push_str("\r\n ");
            used = 1;
        }
        out.push(c);
        used += n;
    }
    out.push_str("\r\n");
}

fn base64(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], chunk.get(1).copied().unwrap_or(0), chunk.get(2).copied().unwrap_or(0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(A[(n >> 18) as usize & 63] as char);
        out.push(A[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { A[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { A[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(v: &[(&str, f64)]) -> Vec<(String, f64)> {
        v.iter().map(|(t, s)| (t.to_string(), *s)).collect()
    }

    #[test]
    fn us_card() {
        let c = parse(&lines(&[
            ("NORTHWIND TRADERS", 14.0),
            ("Alex J. Morgan", 16.0),
            ("Senior Project Manager", 9.0),
            ("T: (555) 010-2030   F: (555) 010-2031", 8.0),
            ("Mobile +1 555 010 4455", 8.0),
            ("alex.morgan@northwind.example.com", 8.0),
            ("www.northwind.example.com", 8.0),
            ("1200 Harbor Blvd, Suite 300", 8.0),
            ("Springfield, IL 62704", 8.0),
            ("Quality since 1999", 7.0),
        ]));
        assert_eq!(c.name, "Alex J. Morgan");
        assert_eq!(c.title, "Senior Project Manager");
        assert_eq!(c.org, "NORTHWIND TRADERS");
        assert_eq!(c.emails, ["alex.morgan@northwind.example.com"]);
        assert_eq!(c.urls, ["https://www.northwind.example.com"]);
        assert_eq!(
            c.phones,
            [
                Phone { kind: PhoneKind::Work, number: "(555) 010-2030".into() },
                Phone { kind: PhoneKind::Fax, number: "(555) 010-2031".into() },
                Phone { kind: PhoneKind::Mobile, number: "+1 555 010 4455".into() },
            ]
        );
        assert_eq!(c.address, "1200 Harbor Blvd, Suite 300\nSpringfield, IL 62704");
        assert_eq!(c.note, "Quality since 1999");
    }

    #[test]
    fn german_card() {
        let c = parse(&lines(&[
            ("Muster Technik GmbH", 12.0),
            ("Dr. Maria Beispiel", 14.0),
            ("Geschäftsführerin", 9.0),
            ("Hauptstraße 12", 8.0),
            ("10115 Berlin", 8.0),
            ("Tel. +49 30 1234567 | Fax +49 30 1234568", 8.0),
            ("m.beispiel@muster-technik.de", 8.0),
        ]));
        assert_eq!(c.name, "Dr. Maria Beispiel");
        assert_eq!(c.org, "Muster Technik GmbH");
        assert_eq!(c.title, "Geschäftsführerin");
        assert_eq!(c.address, "Hauptstraße 12\n10115 Berlin");
        assert_eq!(c.phones.len(), 2);
        assert_eq!(c.phones[1].kind, PhoneKind::Fax);
        let v = c.to_vcard();
        assert!(v.contains("N:Beispiel;Maria;;Dr.;\r\n"), "{v}");
        assert!(v.contains("ADR;TYPE=WORK:;;Hauptstraße 12;Berlin;;10115;\r\n"), "{v}");
    }

    #[test]
    fn name_found_by_email_and_caps() {
        let c = parse(&lines(&[("BLUE HERON STUDIO", 18.0), ("JORDAN LEE", 11.0), ("jordan@blueheron.example", 8.0), ("555 010 9988", 8.0)]));
        // "Studio" makes the big line the company; the e-mail names the person.
        assert_eq!(c.org, "BLUE HERON STUDIO");
        assert_eq!(c.name, "Jordan Lee");
        assert_eq!(c.phones[0].kind, PhoneKind::Work);
    }

    #[test]
    fn a_dot_read_as_a_space_is_put_back() {
        let c = parse(&lines(&[("Jordan Rivera", 14.0), ("jordan rivera@harborview.example", 8.0), ("call me at", 8.0)]));
        assert_eq!(c.emails, ["jordan.rivera@harborview.example"]);
        let c = parse(&lines(&[("Jordan Rivera", 14.0), ("write rivera@harborview.example", 8.0)]));
        assert_eq!(c.emails, ["rivera@harborview.example"]);
    }

    #[test]
    fn a_broken_web_address_and_email_are_mended() {
        // OCR slips seen on real cards (fictional names): the dots of "www.harborview.com" read
        // as spaces, a "www." split and its dot lost, a "t" read as ":" and an e-mail cut short.
        let c = parse(&lines(&[("Jordan Rivera", 12.0), ("www harborview com", 8.0)]));
        assert_eq!(c.urls, vec!["https://www.harborview.com"]);
        let c = parse(&lines(&[("Jordan Rivera", 12.0), ("JRivera@Harborboa:s.co", 8.0), ("WW wharborboats.com", 7.0)]));
        assert_eq!(c.urls, vec!["https://www.harborboats.com"]);
        assert_eq!(c.emails, vec!["JRivera@harborboats.com"]);
        // A real "w" word is left alone.
        let c = parse(&lines(&[("Jordan Rivera", 12.0), ("w wikipedia.org", 8.0)]));
        assert_eq!(c.urls, vec!["https://wikipedia.org"]);
    }

    #[test]
    fn the_one_line_left_in_capitals_is_the_company() {
        let card = [("Riley Morgan", 14.0), ("Lead Boat Builder", 8.0), ("Harbor Light Boatworks", 8.0), ("555-0142", 7.0), ("riley@example.com", 7.0)];
        let c = parse(&lines(&card));
        assert_eq!((c.name.as_str(), c.title.as_str(), c.org.as_str()), ("Riley Morgan", "Lead Boat Builder", "Harbor Light Boatworks"));
        // Two such lines: one may be a slogan, so neither is guessed.
        let c = parse(&lines(&[("Riley Morgan", 14.0), ("Harbor Light Boatworks", 8.0), ("Built By Hand", 8.0)]));
        assert_eq!(c.org, "");
    }

    #[test]
    fn zip_codes_and_street_numbers_are_not_phones() {
        let mut l = "1200 Harbor Blvd, Springfield, IL 62704".to_owned();
        assert!(take_phones(&mut l).is_empty());
        let mut l = "Call 555.010.7788 ext".to_owned();
        assert_eq!(take_phones(&mut l)[0].number, "555.010.7788");
    }

    #[test]
    fn barcode_fills_the_website_and_wins_for_a_contact() {
        let mut c = parse(&lines(&[("Alex Morgan", 14.0), ("alex@northwind.example.com", 8.0)]));
        c.apply_barcode(&Payload::Url("https://northwind.example.com/alex".into()));
        assert_eq!(c.urls, ["https://northwind.example.com/alex"]);
        c.apply_barcode(&Payload::Contact {
            name: "Alexandra Morgan".into(),
            phone: "+15550102030".into(),
            email: "ALEX@northwind.example.com".into(),
            org: "Northwind".into(),
            address: String::new(),
            url: String::new(),
            note: String::new(),
        });
        assert_eq!(c.name, "Alexandra Morgan");
        assert_eq!(c.org, "Northwind");
        assert_eq!(c.emails.len(), 1);
        assert_eq!(c.phones.len(), 1);
    }

    #[test]
    fn two_sides_merge() {
        let mut front = parse(&lines(&[("Alex Morgan", 14.0), ("T 555 010 2030", 8.0)]));
        let back = parse(&lines(&[("Northwind Traders Inc.", 12.0), ("T 555 010 2030", 8.0), ("www.northwind.example.com", 8.0)]));
        front.merge(back);
        assert_eq!(front.org, "Northwind Traders Inc.");
        assert_eq!(front.phones.len(), 1);
        assert_eq!(front.urls.len(), 1);
    }

    #[test]
    fn vcard_is_escaped_folded_crlf() {
        let c = Contact {
            name: "Alex Morgan, PhD".into(),
            org: "Northwind; Traders, Inc.".into(),
            note: "Line one\nLine two \\ end".into(),
            photo: Some(vec![0xff; 200]),
            ..Default::default()
        };
        let v = c.to_vcard();
        assert!(v.starts_with("BEGIN:VCARD\r\nVERSION:3.0\r\n"));
        assert!(v.ends_with("END:VCARD\r\n"));
        assert!(v.contains("N:Morgan;Alex;;;PhD\r\n"), "{v}");
        assert!(v.contains("FN:Alex Morgan\\, PhD\r\n"));
        assert!(v.contains("ORG:Northwind\\; Traders\\, Inc.\r\n"));
        assert!(v.contains("NOTE:Line one\\nLine two \\\\ end\r\n"));
        for line in v.split("\r\n") {
            assert!(line.len() <= 75, "too long: {line}");
            assert!(!line.contains('\n'));
        }
        // Unfolding gives back the photo's base64 in one piece.
        let unfolded = v.replace("\r\n ", "");
        let photo = unfolded.lines().find(|l| l.starts_with("PHOTO")).unwrap();
        assert_eq!(photo.split(':').nth(1).unwrap().trim_end(), base64(&[0xff; 200]));
    }

    #[test]
    fn folding_keeps_utf8_whole() {
        let mut out = String::new();
        fold_into(&mut out, &format!("NOTE:{}", "ü".repeat(60)));
        for line in out.split("\r\n") {
            assert!(line.len() <= 75);
        }
        assert_eq!(out.replace("\r\n ", "").trim_end(), format!("NOTE:{}", "ü".repeat(60)));
    }

    #[test]
    fn base64_matches_known_values() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn barcode_vcard_round_trip() {
        // Our own file read back by the barcode reader's vCard parser.
        let c = Contact { name: "Alex Morgan".into(), org: "Northwind".into(), urls: vec!["https://northwind.example.com".into()], ..Default::default() };
        match slate_barcode::classify(&c.to_vcard()) {
            Payload::Contact { name, org, url, .. } => {
                assert_eq!(name, "Alex Morgan");
                assert_eq!(org, "Northwind");
                assert_eq!(url, "https://northwind.example.com");
            }
            other => panic!("{other:?}"),
        }
    }
}
