//! What a spoken or typed command means, before any agent sees it.
use regex::Regex;
use std::sync::LazyLock;

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static pattern")
}

/// "pakai claude" / "use codex" switches the agent. Each CLI uses its own signed-in account.
pub fn agent_switch(text: &str) -> Option<String> {
    static SWITCH: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"^(?:(?:coba|tolong|lucius|aru|wah|jir|eh|ya|dah)[,.]? )*(?:pakai|pake|ganti ke|switch to|use) (agy|claude|cloud|codex|gemini|opencode|cursor|copilot|qwen|goose|droid|grok|cline|kiro|dsh)(?: code)?(?: (?:saya|aku|gue|deh|dong|aja|ya|lagi))*[.!]?$",
        )
    });
    let text = text.to_lowercase();
    // The recognizer often writes "Claude" as "cloud".
    Some(SWITCH.captures(&text)?[1].replace("cloud", "claude"))
}

/// "pakai haiku" / "model opus" / "pakai claude sonnet" picks the Claude model. "model default"
/// goes back to the one in the user's Claude Code settings.
pub fn model_switch(text: &str) -> Option<String> {
    static SWITCH: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"^(?:(?:coba|tolong|lucius)[,.]? )*(?:(?:pakai|pake|ganti ke|switch to|use)(?: model)?(?: claude)? (haiku|sonnet|opus|fable)|(?:(?:pakai|pake|ganti ke|switch to|use) )?model (?:claude )?(haiku|sonnet|opus|fable|default))[.!]?$",
        )
    });
    let text = text.to_lowercase();
    let found = SWITCH.captures(&text)?;
    let model = found.get(1).or(found.get(2))?;
    Some(model.as_str().to_owned())
}

/// While a task runs, only a stop word or "Lucius, ..." interrupts it, so other audio cannot.
/// `Some("")` means stop only.
pub fn interruption(text: &str) -> Option<String> {
    static STOP: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:lucius[,.!]? )?(?:stop(?: dulu)?|berhenti|hentikan|batal(?:kan)?|cancel)[.!]?$",
        )
    });
    static NAMED: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?i)^(?:(?:eh|hei|hey|halo)[,.!]? )?lucius[,.!:]? (.*\w.*)$"));
    if STOP.is_match(text) {
        return Some(String::new());
    }
    Some(NAMED.captures(text)?[1].to_owned())
}

/// Speech without the fillers and greetings that a mic picks up between commands.
/// Fewer than two words left is no request, apart from known one-word commands.
pub fn without_fillers(text: &str) -> Vec<String> {
    const FILLERS: &str = "a ah aah ada eh ehm em emm enggak gak gitu haa hah hai halo hei hello hey hi hm hmm hmmm huh iya kasih kok lah loh lho lucius makasih mm mmm nah nggak nih no oh ok okay oke okey ooh sih terima thank thanks tuh uh uhm um umm wah wow ya yah yang yeah yep yes yoi you";
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty() && !FILLERS.split(' ').any(|filler| filler == *word))
        .map(str::to_owned)
        .collect()
}

/// What an agent's reply means, as the rules ask for it: "OK" for a finished command, which
/// gives an empty answer, "GAGAL: reason" for a failed one, and anything else as it is.
pub fn verdict(reply: &str) -> Result<String, String> {
    let reply = reply.trim();
    let last = reply.lines().next_back().unwrap_or_default().trim();
    if let Some((mark, reason)) = last.split_once(':')
        && mark.eq_ignore_ascii_case("gagal")
    {
        return Err(reason.trim().to_owned());
    }
    if last.trim_end_matches(['.', '!']).eq_ignore_ascii_case("ok") {
        return Ok(String::new());
    }
    Ok(reply.to_owned())
}

/// A request that only opens ("buka", "open") or closes ("tutup") one app, with the app's name in
/// lower case.
pub fn app_command(text: &str) -> Option<(&'static str, String)> {
    static APP: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|cek|hey|hei|halo|lucius|tolong|coba|please)[,\s]+)*(?:(buka(?:kan|in)?|open)|tutup(?:kan|in)?|close)(?:\s+(?:aplikasi|app|the))?\s+([\p{L}\d-]+(?:\s+[\p{L}\d-]+){0,3}?)(?:\s+(?:dong|ya|deh|please))*[.!]*$",
        )
    });
    // A word that joins a second request or names a place makes it more than an app name.
    static COMPOUND: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"^(?:terus|trus|lalu|kemudian|dan|and|then|sambil|buat|untuk|di|ke|in|cari|carikan|search|kirim|kirimkan|putar|putarkan|play|ketik|tulis)$",
        )
    });
    let found = APP.captures(text)?;
    let app = found[2].to_lowercase();
    let words: Vec<_> = app.split_whitespace().collect();
    if words.iter().any(|word| COMPOUND.is_match(word)) {
        return None;
    }
    let verb = match found.get(1) {
        Some(verb) if verb.as_str().eq_ignore_ascii_case("open") => "open",
        Some(_) => "buka",
        None => "tutup",
    };
    Some((verb, words.join(" ")))
}

/// A request that only goes to an app: "ke Herdr", "pindah ke discord saya". The name is in lower case.
pub fn go_command(text: &str) -> Option<String> {
    static GO: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|hei|hey|halo|lucius|tolong|coba|please)[,\s]+)*(?:(?:pindah|balik|masuk|buka)\s+)?ke(?:\s+(?:aplikasi|app))?\s+([\p{L}\d-]+(?:\s+[\p{L}\d-]+){0,2}?)(?:\s+(?:saya|aku|gue|dong|ya|deh))*[.!]*$",
        )
    });
    Some(GO.captures(text)?[1].to_lowercase())
}

/// "buka browser saya": the browser Windows opens links with, whatever it is called.
pub fn browser_request(text: &str) -> bool {
    static BROWSER: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|hei|hey|halo|lucius|tolong|coba|please)[,\s]+)*(?:buka(?:kan|in)?|open|(?:(?:pindah|balik|masuk)\s+)?ke)(?:\s+(?:my|the))?\s+browser(?:nya)?(?:\s+(?:saya|aku|gue|dong|ya|deh|please))*[.!]*$",
        )
    });
    BROWSER.is_match(text)
}

/// The address of a site that people open by name, for when no installed app has that name.
pub fn site(name: &str) -> Option<&'static str> {
    Some(match name {
        "tiktok" => "https://www.tiktok.com/",
        "youtube" => "https://www.youtube.com/",
        "instagram" => "https://www.instagram.com/",
        _ => return None,
    })
}

/// "cari lagu jazz di youtube", "buka google terus cari resep": the address of the results.
pub fn web_search(text: &str) -> Option<String> {
    static SEARCH: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|hei|hey|halo|lucius|tolong|coba|please)[,\s]+)*(?:(?:cari|cariin|carikan|search) (.+) (?:di|on) (youtube|google)|(?:buka|open) (youtube|google),?(?: (?:terus|trus|lalu|dan|and))? (?:cari|cariin|carikan|search) (.+?))(?: (?:dong|ya|deh))*[.!?]*$",
        )
    });
    // A second step after the search is for the agent.
    static MORE: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)\b(?:terus|trus|lalu|kemudian|then|(?:dan|and) (?:buka|putar|klik|play|open|click))\b|\bdi (?:discord|spotify|tab)\b",
        )
    });
    let found = SEARCH.captures(text.trim())?;
    let query = found.get(1).or(found.get(4))?.as_str();
    let site = found.get(2).or(found.get(3))?.as_str();
    if MORE.is_match(query) {
        return None;
    }
    let query = encode(query);
    Some(if site.eq_ignore_ascii_case("youtube") {
        format!("https://www.youtube.com/results?search_query={query}")
    } else {
        format!("https://www.google.com/search?q={query}")
    })
}

fn encode(query: &str) -> String {
    query
        .bytes()
        .map(|byte| match byte {
            b' ' => "+".to_owned(),
            byte if byte.is_ascii_alphanumeric() => char::from(byte).to_string(),
            byte => format!("%{byte:02X}"),
        })
        .collect()
}

/// "cari akun rinjai di instagram": Instagram's search results, and whether Instagram was named.
/// Without the name it only counts while Instagram is in front.
pub fn account_search(text: &str) -> Option<(String, bool)> {
    static ACCOUNT: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r"(?i)^(?:(?:eh|hei|hey|halo|lucius|tolong|coba|please)[,\s]+)*(?:cari|cariin|carikan|search)\s+(?:akun|user|username)(?:\s+(?:(?:yang\s+)?(?:namanya|bernama)))?\s+(.+?)(\s+(?:di|on)\s+(?:instagram|ig))?(?:\s+(?:dong|ya|deh))*[.!?]*$",
        )
    });
    // A second step, or another app, is for the agent.
    static MORE: LazyLock<Regex> = LazyLock::new(|| {
        regex(r"(?i)\b(?:terus|trus|lalu|kemudian|then|dan|and|di|on|buat|untuk|sambil)\b")
    });
    let found = ACCOUNT.captures(text.trim())?;
    let name = found.get(1)?.as_str();
    if MORE.is_match(name) {
        return None;
    }
    let address = format!(
        "https://www.instagram.com/explore/search/keyword/?q={}",
        encode(name)
    );
    Some((address, found.get(2).is_some()))
}

/// The words stop where a sentence cannot, so the speaker is only thinking.
pub fn unfinished(text: &str) -> bool {
    const OPEN: &str = "aku atau and at buat buka bukain cari cariin carikan chat dan dari dengan di for from gue in kalau karena ke ketik kirim kirimin klik lalu lucius open or pakai pake please pindah putar putarin saya sama search sebuah tapi terus the then to tolong trus tulis tutup untuk with yang";
    let text = text.trim().to_lowercase();
    let last = text
        .trim_end_matches(|c: char| !c.is_alphanumeric())
        .rsplit(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or_default();
    trails_off(&text) || OPEN.split(' ').any(|word| word == last)
}

/// The recognizer wrote that the sentence goes on.
pub fn trails_off(text: &str) -> bool {
    let text = text.trim();
    text.ends_with(',') || text.ends_with("...")
}

/// Turns the saving of microphone clips on or off: "simpan rekaman suara", "stop simpan rekaman
/// suara", "hapus rekaman suara".
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Clips {
    Save,
    Stop,
    Delete,
}

pub fn clips_switch(text: &str) -> Option<Clips> {
    let text = text.trim().trim_end_matches(['.', '!']).to_lowercase();
    match &*text {
        "simpan rekaman suara" => Some(Clips::Save),
        "stop simpan rekaman suara" | "berhenti simpan rekaman suara" => Some(Clips::Stop),
        "hapus rekaman suara" => Some(Clips::Delete),
        _ => None,
    }
}

/// What DeskDive gets. Only simple launch requests lose their speech fillers.
pub fn command_text(text: &str) -> String {
    match app_command(text) {
        Some((verb @ ("buka" | "open"), app)) => format!("{verb} {app}"),
        _ => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn going_to_an_app_names_only_the_app() {
        for (text, app) in [
            ("ke Herdr", Some("herdr")),
            ("Tolong pindah ke Discord saya.", Some("discord")),
            ("buka ke vs code dong", Some("vs code")),
            ("kirim halo ke budi", None),
            ("ke bawah lalu klik putar video", None),
        ] {
            assert_eq!(go_command(text).as_deref(), app, "{text}");
        }
    }

    #[test]
    fn account_searches_open_instagram_results() {
        let url = "https://www.instagram.com/explore/search/keyword/?q=Rinjay".to_owned();
        assert_eq!(
            account_search("cari akun namanya Rinjay."),
            Some((url.clone(), false))
        );
        assert_eq!(
            account_search("Lucius, cariin user Rinjay di instagram dong"),
            Some((url, true))
        );
        for text in [
            "cari akun",
            "cari akun Rinjay di discord",
            "cari akun Rinjay terus follow",
            "cari lagu jazz di youtube",
            "cari akun Rinjay buat aku",
            "cari akun Rinjay untuk tugas",
            "cari akun Rinjay sambil nunggu",
        ] {
            assert_eq!(account_search(text), None, "{text}");
        }
    }

    #[test]
    fn plain_web_searches_become_addresses() {
        let youtube = |query: &str| {
            Some(format!(
                "https://www.youtube.com/results?search_query={query}"
            ))
        };
        for (text, url) in [
            ("Cari lagu jazz di YouTube.", youtube("lagu+jazz")),
            (
                "Buka YouTube terus cari C++ & co",
                youtube("C%2B%2B+%26+co"),
            ),
            (
                "buka youtube, cari cara masak di rumah",
                youtube("cara+masak+di+rumah"),
            ),
            (
                "tolong cariin résumé di google dong",
                Some("https://www.google.com/search?q=r%C3%A9sum%C3%A9".into()),
            ),
            ("cari lagu jazz di youtube terus putar", None),
            ("cari lagu jazz lalu putar di youtube", None),
            ("buka youtube terus cari kopi susu di discord", None),
            ("cari budi di discord", None),
            ("putar lagu jazz di youtube", None),
        ] {
            assert_eq!(web_search(text), url, "{text}");
        }
    }

    #[test]
    fn a_sentence_that_cannot_end_there_is_unfinished() {
        for text in [
            "Buka",
            "kirim halo ke...",
            "Lucius,",
            "buka discord terus",
            "cari lagu yang.",
        ] {
            assert!(unfinished(text), "{text}");
        }
        for text in ["Buka Discord.", "jam berapa sekarang?", "tutup itu", ""] {
            assert!(!unfinished(text), "{text}");
        }
    }

    #[test]
    fn launch_requests_lose_their_fillers() {
        for (said, sent) in [
            ("Eh cek, coba bukain aplikasi Discord dong.", "buka discord"),
            ("Tolong buka kalkulator.", "buka kalkulator"),
            ("buka kalkulator", "buka kalkulator"),
            ("Please open the Task  Manager please", "open task manager"),
            ("jangan buka discord", "jangan buka discord"),
            ("buka youtube, cari lagu", "buka youtube, cari lagu"),
        ] {
            assert_eq!(command_text(said), sent);
        }
    }

    #[test]
    fn app_commands_name_one_app_and_nothing_else() {
        let open = |app: &str| Some(("buka", app.to_owned()));
        let close = |app: &str| Some(("tutup", app.to_owned()));
        for (said, expected) in [
            ("Buka Photoshop.", open("photoshop")),
            ("bukain epic games launcher", open("epic games launcher")),
            ("Tolong tutupin aplikasi Spotify dong", close("spotify")),
            ("Close the Notepad.", close("notepad")),
            ("buka whatsapp terus kirim", None),
            ("buka whatsapp terus kirim halo ke budi", None),
            ("buka spotify putar lagu", None),
            ("buka github di chrome", None),
            ("tutup spotify lalu discord", None),
            ("buka", None),
            ("penutup word", None),
        ] {
            assert_eq!(app_command(said), expected, "{said}");
        }
    }

    #[test]
    fn fillers_leave_nothing_to_do() {
        for heard in [
            "Eh.",
            "hmm",
            "Oke, ya.",
            "Terima kasih.",
            "Halo Lucius",
            "...",
        ] {
            assert!(without_fillers(heard).is_empty(), "{heard}");
        }
        assert_eq!(without_fillers("Eh, budi."), ["budi"]);
        assert_eq!(without_fillers("oke buka discord"), ["buka", "discord"]);
    }

    #[test]
    fn verdicts_hide_success_and_keep_reasons_and_answers() {
        let answer = |text: &str| Ok(text.to_owned());
        for (reply, meaning) in [
            ("OK", answer("")),
            (" ok.\n", answer("")),
            ("Discord sudah terbuka.\nOK", answer("")),
            ("", answer("")),
            ("GAGAL: Budi tidak ada.", Err("Budi tidak ada.".to_owned())),
            ("Pertama.\n\nKedua.", answer("Pertama.\n\nKedua.")),
            (
                "Kata gagal berarti: tidak berhasil",
                answer("Kata gagal berarti: tidak berhasil"),
            ),
        ] {
            assert_eq!(verdict(reply), meaning, "{reply}");
        }
    }

    #[test]
    fn agent_switch_needs_the_whole_phrase() {
        for (said, agent) in [
            ("Pakai Claude Code.", Some("claude")),
            ("pakai cloud deh.", Some("claude")),
            ("Wah, pakai Claude.", Some("claude")),
            ("Aru pakai Claude.", Some("claude")),
            ("pakai claude saya", Some("claude")),
            ("use codex", Some("codex")),
            ("ganti ke gemini!", Some("gemini")),
            ("pakai baju merah", None),
            ("use codex to open discord", None),
        ] {
            assert_eq!(agent_switch(said).as_deref(), agent, "{said}");
        }
    }

    #[test]
    fn model_switch_needs_a_known_model() {
        for (said, model) in [
            ("Pakai Haiku.", Some("haiku")),
            ("pakai claude sonnet", Some("sonnet")),
            ("Lucius, ganti ke model opus!", Some("opus")),
            ("model fable", Some("fable")),
            ("pakai model default", Some("default")),
            ("pakai default", None),
            ("pakai claude", None),
            ("model baju", None),
            ("pakai haiku buat puisi", None),
            ("haiku", None),
        ] {
            assert_eq!(model_switch(said).as_deref(), model, "{said}");
        }
        assert_eq!(agent_switch("pakai haiku"), None);
    }

    #[test]
    fn only_stop_words_or_the_name_interrupt() {
        for (heard, next) in [
            ("buka youtube", None),
            ("jangan stop dulu ya", None),
            ("Lucius", None),
            ("Stop.", Some("")),
            ("stop dulu", Some("")),
            ("Lucius, berhenti!", Some("")),
            ("batalkan", Some("")),
            ("Cancel", Some("")),
            ("Lucius, buka kalkulator.", Some("buka kalkulator.")),
            ("Hey, Lucius: tutup itu", Some("tutup itu")),
        ] {
            assert_eq!(interruption(heard).as_deref(), next, "{heard}");
        }
    }
}

#[cfg(test)]
#[test]
fn a_bare_browser_means_the_default_one() {
    for said in [
        "buka browser saya.",
        "Buka browser.",
        "tolong bukain browsernya dong",
        "ke browser",
        "open my browser",
    ] {
        assert!(browser_request(said), "{said}");
    }
    for said in [
        "buka browser saya yang private",
        "tutup browser",
        "buka browser terus cari resep",
        "buka Brave",
    ] {
        assert!(!browser_request(said), "{said}");
    }
}
