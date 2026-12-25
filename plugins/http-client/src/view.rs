//! 分頁的畫面：清單、環境標籤、結果卡片。只把狀態變成回答，不送請求。

use std::collections::BTreeSet;
use std::path::Path;

use am_plugin_sdk::{Action, Request, Response, Row};

use crate::parse::Refusal;
use crate::send::{Body, Failure, TIMEOUT};
use crate::tab::{Job, Jobs, Listing};

/// 給人看的位置：查詢字串與帳密常常是金鑰
pub fn place(url: &str) -> String {
    let url = url.split(['?', '#']).next().unwrap_or_default();
    match url.split_once("://") {
        Some((scheme, rest)) => {
            let (host, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
            format!(
                "{scheme}://{}{path}",
                host.rsplit('@').next().unwrap_or_default()
            )
        }
        None => url.to_owned(),
    }
}

fn button(id: &str, title: String, icon: &str) -> Action {
    Action {
        id: id.to_owned(),
        title,
        icon: icon.to_owned(),
        ..Action::default()
    }
}

pub fn refusal(request: &Request, why: &Refusal) -> String {
    match why {
        Refusal::Undefined(names) => request
            .tr("Not sent: undefined variables: {names}")
            .replace("{names}", &names.join(", ")),
        Refusal::FromFile => {
            request.tr("Not sent: a body read from a file (`< path`) is not supported")
        }
        Refusal::BadHeader(line) => request
            .tr("Not sent: this line is not a header: {line}")
            .replace("{line}", line),
        Refusal::Authorization(scheme) => request
            .tr("Not sent: {scheme} signing is not supported, so the key would go out as written")
            .replace("{scheme}", scheme),
        Refusal::BrokenEnvironment(file) => request
            .tr("Not sent: could not read the environment file {file}")
            .replace("{file}", file),
        Refusal::TooLarge => {
            request.tr("Not sent: the requests in this folder are too large to expand")
        }
        Refusal::Address(url) => request
            .tr("Not sent: not an http or https address: {url}")
            .replace("{url}", &place(url)),
    }
}

fn result_card(request: &Request, id: &str, job: &Job) -> Row {
    let place = if job.environment.is_empty() {
        job.place.clone()
    } else {
        format!("{} · {}", job.environment, job.place)
    };
    let mut card = Row {
        id: format!("result|{id}"),
        depth: 1,
        card: true,
        label: job.method.clone(),
        meta: place,
        ..Row::default()
    };
    let close = || {
        vec![Action {
            id: "close".to_owned(),
            title: request.tr("Close"),
            ..Action::default()
        }]
    };
    match &job.done {
        None => {
            card.spin = true;
            card.icon = "spinner".to_owned();
            card.status = request.tr("Sending…");
            card.tone = "muted".to_owned();
        }
        Some(Err(failure)) => {
            card.text = request.tr("No response");
            card.tone = "danger".to_owned();
            card.status = match failure {
                Failure::TimedOut => request
                    .tr("Timed out after {seconds} s")
                    .replace("{seconds}", &TIMEOUT.as_secs().to_string()),
                Failure::Other(problem) => problem.clone(),
            };
            card.buttons = close();
        }
        Some(Ok(answer)) => {
            card.text = format!("{} {}", answer.status, answer.reason)
                .trim_end()
                .to_owned();
            card.detail = format!("{} ms", answer.elapsed.as_millis());
            card.tone = match answer.status {
                200..300 => "success",
                300..400 => "warning",
                400.. => "danger",
                _ => "muted",
            }
            .to_owned();
            if !answer.kind.is_empty() {
                card.meta = format!("{}\n{}", card.meta, answer.kind);
            }
            let mut notes = Vec::new();
            if !answer.location.is_empty() {
                notes.push(
                    request
                        .tr("Redirect not followed: {location}")
                        .replace("{location}", &answer.location),
                );
            }
            match &answer.body {
                Body::Empty => notes.push(request.tr("Empty response")),
                Body::Binary(bytes) => {
                    notes.push(
                        request
                            .tr("Binary data, {bytes} bytes read")
                            .replace("{bytes}", &bytes.to_string()),
                    );
                }
                Body::Text(text, cut) => {
                    card.body.clone_from(text);
                    if *cut {
                        notes.push(request.tr("Only the beginning is shown"));
                    }
                }
            }
            if let Some(problem) = &answer.broken {
                card.tone = "danger".to_owned();
                notes.push(
                    request
                        .tr("The response broke off: {problem}")
                        .replace("{problem}", problem),
                );
            }
            card.status = notes.join("\n");
            card.buttons = close();
        }
    }
    card
}

pub fn draw(request: &Request, directory: &Path, listing: &Listing, jobs: &Jobs) -> Response {
    let mut response = Response {
        corner: vec![button("reload", request.tr("Reload"), "refresh")],
        ..Response::default()
    };
    if !listing.environments.is_empty() {
        let chip = |id: String, title: String, checked: bool| Action {
            id,
            title,
            checked,
            section: "environment".to_owned(),
            ..Action::default()
        };
        response.filters.push(chip(
            "env:".to_owned(),
            request.tr("No environment"),
            listing.chosen.is_empty(),
        ));
        response.filters.extend(
            listing
                .environments
                .iter()
                .map(|one| chip(format!("env:{one}"), one.clone(), *one == listing.chosen)),
        );
    }
    if listing.partial {
        response.lines = vec![request.tr("Too much to search; some files are not listed")];
    } else if listing.entries.is_empty() {
        response.lines = vec![request.tr("No requests in .http files here")];
    }
    let mut placed = BTreeSet::new();
    let mut file = usize::MAX;
    for entry in &listing.entries {
        if entry.file != file {
            file = entry.file;
            let path = listing
                .files
                .get(file)
                .map(|one| one.path.display().to_string())
                .unwrap_or_default();
            response.rows.push(Row {
                id: format!("file|{path}"),
                text: path,
                icon: "file".to_owned(),
                strong: true,
                ..Row::default()
            });
        }
        let job = jobs.get(&(directory.to_path_buf(), entry.id.clone()));
        let sending = job.is_some_and(Job::sending);
        response.rows.push(Row {
            id: entry.id.clone(),
            // 顯示代換前的寫法，金鑰不會出現在清單上
            text: format!("{} {}", entry.request.method, entry.request.url),
            detail: entry.request.name.clone(),
            depth: 1,
            icon: if sending {
                "spinner".to_owned()
            } else {
                String::new()
            },
            spin: sending,
            buttons: vec![button("open", request.tr("Show in file"), "file")],
            ..Row::default()
        });
        if let Some(job) = job {
            placed.insert(&entry.id);
            response.rows.push(result_card(request, &entry.id, job));
        }
    }
    // 送出後請求改了或換了環境，清單上沒有那一列了：結果照樣要看得到，不然可能再送一次
    for ((_, id), job) in jobs
        .iter()
        .filter(|((at, id), _)| at == directory && !placed.contains(id))
    {
        response.rows.push(result_card(request, id, job));
    }
    response.pending = jobs
        .iter()
        .any(|((at, _), job)| at == directory && job.sending());
    response
}

#[cfg(test)]
mod tests {
    use super::place;

    #[test]
    fn keys_are_left_out_of_the_shown_address() {
        assert_eq!(place("https://me:pw@h:1/a?k=v#x"), "https://h:1/a");
    }
}
