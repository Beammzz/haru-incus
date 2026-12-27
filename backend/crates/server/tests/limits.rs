//! The limits of a project and of its instances. The fake Incus refuses every
//! step that is over a cap or leaves an instance without a limit.

use axum::http::{Method, StatusCode};
use serde_json::{Value, json};

mod common;

use common::incus::kept_as;
use common::oci::{OLD, OLDEST, Test, setup};

const MIB: u64 = 1 << 20;
/// What the hub adds to a cap on memory.
const SPARE: u64 = 65536;

async fn send(t: &Test, method: Method, url: &str, body: Value) -> (StatusCode, Value) {
    let hub = &t.env.hub;
    hub.request(method, url, Some(&hub.session), &[], Some(body))
        .await
}

fn project_url(t: &Test, project: &str) -> String {
    format!("/api/v1/hosts/{}/projects/{project}/limits", t.env.host)
}

async fn read(t: &Test, project: &str) -> Value {
    let (status, limits) = t.env.hub.get(&project_url(t, project)).await;
    assert_eq!(status, StatusCode::OK, "{limits}");
    limits
}

async fn ended(t: &mut Test, (status, reply): (StatusCode, Value), kind: &str) -> Value {
    assert_eq!(status, StatusCode::ACCEPTED, "{reply}");
    let job = t.finished(reply["job_id"].as_str().unwrap()).await;
    assert_eq!(job["kind"], kind);
    job
}

/// Set the limits of `media`, and expect it to work.
async fn set(t: &mut Test, body: Value) {
    let reply = send(t, Method::PUT, &project_url(t, "media"), body).await;
    let job = ended(t, reply, "project.limits").await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(job["target"], "media");
}

/// Nothing is written, and this is why.
async fn refused(t: &Test, body: Value, why: &str) {
    let before = t.writes().len();
    let (status, reply) = send(t, Method::PUT, &project_url(t, "media"), body).await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
    assert_eq!(reply["error"]["message"], why);
    assert_eq!(t.writes().len(), before);
}

/// `arr` and `jelly` in the project `media`, without limits.
async fn media() -> Test {
    let t = setup().await;
    t.incus.add_project("media", false);
    for name in ["arr", "jelly"] {
        t.incus.add_oci(&kept_as("media", name), OLD);
    }
    // They had the port of `web`.
    for name in ["media_arr", "media_jelly"] {
        t.incus.edit(name, |one| one["devices"] = json!({}));
    }
    t
}

fn given(t: &Test, name: &str) -> [Value; 2] {
    let config = &t.incus.instance(&kept_as("media", name))["config"];
    ["limits.memory", "limits.cpu"].map(|key| config[key].clone())
}

/// `media` has 3 GiB: `arr` 1 and `jelly` 2.
async fn capped() -> Test {
    let mut t = media().await;
    let instances = json!([
        {"name": "arr", "memory_mib": 1024}, {"name": "jelly", "memory_mib": 2048},
    ]);
    set(&mut t, json!({"memory_mib": 3072, "instances": instances})).await;
    t
}

#[tokio::test]
async fn a_cap_comes_after_the_limits_it_needs() {
    let t = capped().await;
    assert_eq!(
        t.incus.project("media")["config"]["limits.memory"],
        (3072 * MIB + SPARE).to_string()
    );
    assert_eq!(given(&t, "arr"), [json!("1024MiB"), Value::Null]);
    assert_eq!(given(&t, "jelly"), [json!("2048MiB"), Value::Null]);
    assert_eq!(
        t.writes(),
        [
            "PATCH /1.0/instances/arr?project=media",
            "PATCH /1.0/instances/jelly?project=media",
            "PUT /1.0/projects/media",
        ]
    );
    // What the hub adds is never shown.
    assert_eq!(
        read(&t, "media").await,
        json!({
            "memory_mib": 3072, "cpus": null, "disk_gib": null,
            "kept_cpus": 0, "other_disk_mib": 0,
            "instances": [
                {"name": "arr", "vm": false, "memory_mib": 1024, "cpus": null, "disk_gib": null},
                {"name": "jelly", "vm": false, "memory_mib": 2048, "cpus": null, "disk_gib": null},
            ],
        })
    );
    let url = format!("/api/v1/hosts/{}/projects", t.env.host);
    let (_, list) = t.env.hub.get(&url).await;
    assert_eq!(list[1]["memory"]["limit"], 3072 * MIB);
}

/// One gives to the other, the cap goes down and up: no step is over it.
#[tokio::test]
async fn a_new_split_never_goes_over_the_cap() {
    let mut t = capped().await;
    for (cap, arr, jelly) in [
        (3072, 2048, 1024),
        (3072, 1024, 2048),
        (1536, 512, 1024),
        (4096, 3072, 1024),
        (2048, 1024, 1024),
    ] {
        let instances = json!([
            {"name": "arr", "memory_mib": arr}, {"name": "jelly", "memory_mib": jelly},
        ]);
        set(&mut t, json!({"memory_mib": cap, "instances": instances})).await;
        let limits = read(&t, "media").await;
        assert_eq!(limits["memory_mib"], cap);
        assert_eq!(limits["instances"][0]["memory_mib"], arr);
        assert_eq!(limits["instances"][1]["memory_mib"], jelly);
    }
    // The same again writes nothing.
    let writes = t.writes().len();
    set(&mut t, json!({"memory_mib": 2048, "instances": []})).await;
    assert_eq!(t.writes().len(), writes);
}

#[tokio::test]
async fn a_cap_can_be_taken_away_with_the_limits() {
    let mut t = capped().await;
    let instances = json!([{"name": "arr", "memory_mib": 0}]);
    set(&mut t, json!({"cpus": null, "instances": instances})).await;
    let config = t.incus.project("media")["config"].clone();
    assert_eq!(config.get("limits.memory"), None);
    assert_eq!(given(&t, "arr"), [Value::Null, Value::Null]);
    assert_eq!(given(&t, "jelly")[0], "2048MiB");
}

#[tokio::test]
async fn what_does_not_fit_is_refused_with_numbers() {
    let mut t = media().await;
    refused(
        &t,
        json!({"memory_mib": 3072, "instances": []}),
        "memory: arr and jelly have no limit; with one for the project, each instance needs its own",
    )
    .await;
    let both = |arr: u32, jelly: u32| {
        json!([
            {"name": "arr", "memory_mib": arr, "cpus": 1},
            {"name": "jelly", "memory_mib": jelly, "cpus": 2},
        ])
    };
    refused(
        &t,
        json!({"memory_mib": 3072, "instances": both(1024, 2049)}),
        "memory: the instances get 3073 MiB, but the project has 3072 MiB",
    )
    .await;
    refused(
        &t,
        json!({"cpus": 2, "instances": both(1024, 2048)}),
        "cpus: the instances get 3, but the project has 2",
    )
    .await;
    refused(
        &t,
        json!({"instances": [{"name": "nope", "cpus": 1}]}),
        "instances[0].name: no such instance in the project",
    )
    .await;
    refused(
        &t,
        json!({"instances": [{"name": "arr", "cpus": 1}, {"name": "arr", "cpus": 2}]}),
        "instances[1].name: given twice",
    )
    .await;
    refused(
        &t,
        json!({"instances": [{"name": "arr", "memory_mib": 63}]}),
        "instances[0].memory_mib: 64 to 1048576, or 0 for none",
    )
    .await;
    refused(
        &t,
        json!({"memory_mib": 1, "instances": []}),
        "memory_mib: 64 to 16777216",
    )
    .await;

    // One of them pins its CPUs: Incus can't add that up.
    t.incus.edit("media_arr", |arr| {
        arr["config"]["limits.cpu"] = "0-3".into();
    });
    refused(
        &t,
        json!({"cpus": 8, "instances": [{"name": "jelly", "cpus": 1}]}),
        "cpus: arr has no limit; with one for the project, each instance needs its own",
    )
    .await;
    set(&mut t, json!({"cpus": 3, "instances": both(1024, 2048)})).await;
    assert_eq!(given(&t, "jelly"), [json!("2048MiB"), json!("2")]);
}

#[tokio::test]
async fn kept_versions_are_parked_first_and_cost_a_cpu() {
    let mut t = media().await;
    t.incus.add_oci("media_arr-old", OLDEST);
    t.incus.edit("media_arr-old", |old| {
        old["status"] = "Stopped".into();
        old["config"]["user.incusui.previous_of"] = "arr".into();
        old["config"]["limits.memory"] = "8GiB".into();
    });
    let limits = read(&t, "media").await;
    assert_eq!(limits["kept_cpus"], 1);
    assert_eq!(limits["instances"].as_array().unwrap().len(), 2);
    let instances = json!([
        {"name": "arr", "memory_mib": 1024, "cpus": 1},
        {"name": "jelly", "memory_mib": 2048, "cpus": 2},
    ]);
    refused(
        &t,
        json!({"cpus": 3, "instances": instances}),
        "cpus: the instances get 3 and versions kept by updates 1, but the project has 3",
    )
    .await;
    let body = json!({"memory_mib": 3072, "cpus": 4, "instances": instances});
    set(&mut t, body).await;
    assert_eq!(given(&t, "arr-old"), [json!("1"), json!("1")]);
    let own = t.incus.instance("media_arr-old")["config"]["user.incusui.limits"].clone();
    assert_eq!(own, r#"{"limits.cpu":"","limits.memory":"8GiB"}"#);
}

#[tokio::test]
async fn a_disk_cap_counts_volumes_and_the_state_of_vms() {
    let mut t = setup().await;
    t.incus.add_project("lab", true);
    t.incus.add_oci("lab_box", OLD);
    t.incus.add_oci("lab_vm", OLD);
    t.incus.edit("lab_vm", |vm| {
        vm["type"] = "virtual-machine".into();
        vm["devices"]["root"] =
            json!({"type": "disk", "path": "/", "pool": "default", "size": "20GiB"});
    });
    t.incus.add_volume("lab", "data", Some("5GiB"));
    let limits = read(&t, "lab").await;
    assert_eq!(limits["other_disk_mib"], 5 * 1024 + 500);
    assert_eq!(limits["instances"][1]["disk_gib"], 20);

    let url = project_url(&t, "lab");
    let body = |cap: u32, vm: u32| {
        json!({"disk_gib": cap, "instances": [
            {"name": "box", "disk_gib": 10}, {"name": "vm", "disk_gib": vm},
        ]})
    };
    for (body, why) in [
        (
            body(35, 20),
            "disk: the instances get 30720 MiB, and volumes, kept versions and the state of VMs \
             5620 MiB, but the project has 35840 MiB",
        ),
        (
            body(99, 19),
            "instances[1].disk_gib: the disk of a VM can't get smaller",
        ),
    ] {
        let (status, reply) = send(&t, Method::PUT, &url, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(reply["error"]["message"], why);
    }
    let reply = send(&t, Method::PUT, &url, body(41, 25)).await;
    let job = ended(&mut t, reply, "project.limits").await;
    assert_eq!(job["state"], "success", "{job}");
    let root = |name: &str| t.incus.instance(name)["devices"]["root"].clone();
    // The profile's device, with a size.
    let sized = |size: &str| json!({"type": "disk", "path": "/", "pool": "default", "size": size});
    assert_eq!(root("lab_box"), sized("10GiB"));
    assert_eq!(root("lab_vm"), sized("25GiB"));
    // The others stay.
    assert!(t.incus.instance("lab_box")["devices"]["vol-0"].is_object());
    assert_eq!(t.incus.project("lab")["config"]["limits.disk"], "41GiB");

    // One without a size can't be added up.
    t.incus.add_volume("lab", "photos", None);
    let (status, reply) = send(&t, Method::PUT, &url, body(99, 25)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply["error"]["message"],
        "disk: the volume photos has no size limit; with one for the project, each needs its own"
    );
}

#[tokio::test]
async fn a_failed_step_says_what_stays() {
    let mut t = media().await;
    t.incus
        .fail_next("PATCH", "/1.0/instances/jelly", "no such cgroup");
    let instances = json!([
        {"name": "arr", "memory_mib": 1024}, {"name": "jelly", "memory_mib": 2048},
    ]);
    let body = json!({"memory_mib": 3072, "instances": instances});
    let reply = send(&t, Method::PUT, &project_url(&t, "media"), body).await;
    let job = ended(&mut t, reply, "project.limits").await;
    assert_eq!(
        job["message"],
        "jelly: no such cgroup. What was changed before it stays: arr"
    );
    let config = t.incus.project("media")["config"].clone();
    assert_eq!(config.get("limits.memory"), None);
}

#[tokio::test]
async fn an_instance_gets_its_own_limits() {
    let mut t = capped().await;
    let url = |name: &str, project: &str| {
        format!(
            "/api/v1/hosts/{}/instances/{name}/limits?project={project}",
            t.env.host
        )
    };
    let (jelly, web, nope) = (
        url("jelly", "media"),
        url("web", "default"),
        url("nope", "media"),
    );
    for (body, why) in [
        (
            json!({"memory_mib": 2049}),
            "memory: the instances get 3073 MiB, but the project has 3072 MiB",
        ),
        (
            json!({"memory_mib": 0}),
            "memory: jelly has no limit; with one for the project, each instance needs its own",
        ),
        (json!({"cpus": 257}), "cpus: 1 to 256, or 0 for none"),
    ] {
        let (status, reply) = send(&t, Method::PATCH, &jelly, body).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{reply}");
        assert_eq!(reply["error"]["message"], why);
    }
    let body = json!({"memory_mib": 1536, "cpus": 2});
    let reply = send(&t, Method::PATCH, &jelly, body.clone()).await;
    let job = ended(&mut t, reply, "instance.limits").await;
    assert_eq!(
        (&job["state"], &job["project"]),
        (&json!("success"), &json!("media"))
    );
    assert_eq!(given(&t, "jelly"), [json!("1536MiB"), json!("2")]);

    // Outside of a capped project one can be taken away.
    for body in [body, json!({"memory_mib": 0})] {
        let reply = send(&t, Method::PATCH, &web, body).await;
        let job = ended(&mut t, reply, "instance.limits").await;
        assert_eq!(job["state"], "success", "{job}");
    }
    let config = t.incus.instance("web")["config"].clone();
    assert_eq!(config.get("limits.memory"), None);
    assert_eq!(config["limits.cpu"], "2");

    let (status, _) = send(&t, Method::PATCH, &nope, json!({"cpus": 1})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

/// While it downloads, the new version would be made without knowing of the
/// cap. In the swap, the container itself has the mark of a kept version.
#[tokio::test]
async fn not_while_an_update_runs() {
    for held in ["create:", "stop:"] {
        let mut t = media().await;
        t.incus.hold_next(held);
        let url = format!("{}?project=media", t.url("arr", "update"));
        let (_, update) = t.env.hub.post(&url, json!({})).await;
        common::hub::wait_until(|| t.incus.is_holding()).await;
        let body = json!({"instances": [{"name": "jelly", "cpus": 1}]});
        let (status, reply) = send(&t, Method::PUT, &project_url(&t, "media"), body).await;
        assert_eq!(status, StatusCode::CONFLICT, "{held} {reply}");
        t.incus.release();
        let job = t.finished(update["job_id"].as_str().unwrap()).await;
        assert_eq!(job["state"], "success", "{job}");
    }
}

/// The locks of the others aren't its to take.
#[tokio::test]
async fn limits_of_one_touch_no_other() {
    let mut t = capped().await;
    t.incus.add_oci("media_arr-old", OLDEST);
    t.incus.edit("media_arr-old", |old| {
        old["status"] = "Stopped".into();
        old["config"]["user.incusui.previous_of"] = "arr".into();
        old["config"]["limits.memory"] = "1MiB".into();
    });
    let before = t.writes().len();
    let url = format!(
        "/api/v1/hosts/{}/instances/jelly/limits?project=media",
        t.env.host
    );
    let reply = send(&t, Method::PATCH, &url, json!({"memory_mib": 1024})).await;
    let job = ended(&mut t, reply, "instance.limits").await;
    assert_eq!(job["state"], "success", "{job}");
    assert_eq!(
        t.writes()[before..],
        ["PATCH /1.0/instances/jelly?project=media"]
    );
}

#[tokio::test]
async fn default_can_be_capped_too() {
    let mut t = setup().await;
    let body = json!({"memory_mib": 1024, "instances": [{"name": "web", "memory_mib": 1024}]});
    let reply = send(&t, Method::PUT, &project_url(&t, "default"), body).await;
    let job = ended(&mut t, reply, "project.limits").await;
    assert_eq!(job["state"], "success", "{job}");
    // And its containers can still be updated.
    t.updated().await;
    assert_eq!(read(&t, "default").await["memory_mib"], 1024);
}

/// Incus takes the config of a project as a whole, with its features.
#[tokio::test]
async fn a_cap_leaves_the_rest_of_the_project() {
    let mut t = capped().await;
    t.incus.set_cap("media", json!({"user.note": "mine"}));
    let before = t.incus.project("media");
    set(&mut t, json!({"memory_mib": 4096, "instances": []})).await;
    let mut expected = before.clone();
    expected["config"]["limits.memory"] = (4096 * MIB + SPARE).to_string().into();
    let after = t.incus.project("media");
    assert_eq!(after["config"], expected["config"]);
    assert_eq!(after["description"], before["description"]);

    // An empty one that is separate stays so.
    t.incus.add_project("lab", true);
    let reply = send(
        &t,
        Method::PUT,
        &project_url(&t, "lab"),
        json!({"cpus": 2, "instances": []}),
    )
    .await;
    let job = ended(&mut t, reply, "project.limits").await;
    assert_eq!(job["state"], "success", "{job}");
    let config = t.incus.project("lab")["config"].clone();
    assert_eq!(
        (&config["features.profiles"], &config["limits.cpu"]),
        (&json!("true"), &json!("2"))
    );
}

/// By hand, in units that the app doesn't show in full.
#[tokio::test]
async fn a_cap_that_was_not_touched_stays() {
    let mut t = capped().await;
    t.incus.set_cap(
        "media",
        json!({"limits.memory": "4GB", "limits.disk": "50GB"}),
    );
    let limits = read(&t, "media").await;
    assert_eq!(
        (&limits["memory_mib"], &limits["disk_gib"]),
        (&json!(3814), &json!(46))
    );
    let body = json!({"memory_mib": 3814, "disk_gib": null, "instances": []});
    set(&mut t, body).await;
    let config = t.incus.project("media")["config"].clone();
    assert_eq!(config["limits.memory"], "4GB");
    assert_eq!(config.get("limits.disk"), None);
}

/// Parked, it would have a byte of memory while it runs.
#[tokio::test]
async fn a_version_that_runs_is_never_parked() {
    let mut t = media().await;
    t.incus.add_oci("media_arr-old", OLDEST);
    t.incus.edit("media_arr-old", |old| {
        old["config"]["user.incusui.previous_of"] = "arr".into();
    });
    let instances = json!([
        {"name": "arr", "memory_mib": 1024}, {"name": "jelly", "memory_mib": 2048},
    ]);
    let body = json!({"memory_mib": 3072, "instances": instances});
    let before = t.writes().len();
    let url = project_url(&t, "media");
    let (status, reply) = send(&t, Method::PUT, &url, body.clone()).await;
    assert_eq!(status, StatusCode::CONFLICT, "{reply}");
    assert_eq!(
        reply["error"]["message"],
        "arr-old is a version of arr and runs: roll arr back or stop arr-old first"
    );
    assert_eq!(t.writes().len(), before);
    t.incus
        .edit("media_arr-old", |old| old["status"] = "Stopped".into());
    set(&mut t, body).await;
}

/// Its state counts as soon as it has a size.
#[tokio::test]
async fn a_vm_that_gets_a_size_gets_its_state_too() {
    let t = media().await;
    t.incus.edit("media_arr", |vm| {
        vm["type"] = "virtual-machine".into();
        vm["devices"]["root"] = json!({"type": "disk", "path": "/", "pool": "default"});
    });
    assert_eq!(read(&t, "media").await["other_disk_mib"], 500);
    refused(
        &t,
        json!({"disk_gib": 30, "instances": [
            {"name": "arr", "disk_gib": 20}, {"name": "jelly", "disk_gib": 10},
        ]}),
        "disk: the instances get 30720 MiB, and volumes, kept versions and the state of VMs \
         500 MiB, but the project has 30720 MiB",
    )
    .await;
}
