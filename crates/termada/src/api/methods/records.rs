//! API methods on the record of the work: turns, requests, machines and the briefing.

use super::*;

pub(super) fn session_snapshot(client: &mut Client) -> Answer {
    let (model, shown) = look(client)?;
    done(ResponseResult::SessionSnapshot {
        snapshot: Box::new(info::snapshot(&model, &shown)),
    })
}

pub(super) fn turn_get(client: &mut Client, p: termada_api::schema::TurnTarget) -> Answer {
    let model = client_model(client)?;
    let turn = crate::turn::find(&model, &p.turn_id).map_err(|e| Fail::new("turn_not_found", e))?;
    let turns =
        crate::turn::with_files(client, &[turn]).map_err(|e| Fail::new("turn_not_found", e))?;
    done(ResponseResult::TurnInfo {
        turn: record(turns.first())?,
    })
}

pub(super) fn turn_diff(
    paths: &Paths,
    client: &mut Client,
    p: termada_api::schema::TurnDiffParams,
) -> Answer {
    let model = client_model(client)?;
    let turn = crate::turn::find(&model, &p.turn_id).map_err(|e| Fail::new("turn_not_found", e))?;
    let patch =
        crate::turn::diff(paths, turn, p.also).map_err(|e| Fail::new("turn_diff_failed", e))?;
    done(ResponseResult::TurnDiff {
        diff: String::from_utf8_lossy(&patch).into_owned(),
    })
}

pub(super) fn request_list(
    client: &mut Client,
    p: termada_api::schema::RequestListParams,
) -> Answer {
    let model = client_model(client)?;
    done(ResponseResult::RequestList {
        requests: records(crate::requests::listed(&model, p.all))?,
    })
}

pub(super) fn request_get(client: &mut Client, p: termada_api::schema::RequestTarget) -> Answer {
    let model = client_model(client)?;
    let request = crate::requests::find(&model, &p.request_id)
        .map_err(|e| Fail::new("request_not_found", e))?;
    done(ResponseResult::RequestInfo {
        request: record(request)?,
    })
}

pub(super) fn request_answer(
    client: &mut Client,
    p: termada_api::schema::RequestAnswerParams,
) -> Answer {
    let model = client_model(client)?;
    let request = crate::requests::find(&model, &p.request_id)
        .map_err(|e| Fail::new("request_not_found", e))?
        .id;
    let decision = crate::requests::Decision {
        allow: p.allow,
        deny: p.deny,
        message: p.message,
        choose: p.choose,
        text: p.text,
    };
    let status = crate::requests::answer(client, request, decision, "api", || {})
        .map_err(|e| Fail::new("request_answer_failed", e))?;
    done(ResponseResult::RequestAnswered {
        status: status.to_string(),
    })
}

pub(super) fn machine_list(paths: &Paths) -> Answer {
    let machines = crate::machine::load(paths).map_err(|e| Fail::new("machine_list_failed", e))?;
    done(ResponseResult::MachineList {
        machines: records(machines)?,
    })
}

pub(super) fn briefing_get(
    paths: &Paths,
    client: &mut Client,
    p: termada_api::schema::BriefingGetParams,
) -> Answer {
    let briefing = crate::briefing::gather(paths, client, p.since_ms)
        .map_err(|e| Fail::new("briefing_failed", e))?;
    done(ResponseResult::Briefing {
        briefing: record(briefing)?,
    })
}
