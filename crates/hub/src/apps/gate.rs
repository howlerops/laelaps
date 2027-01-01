//! Who gets in at Cloudflare (APP-010): the list of people, and the rule that opens one app to everybody.
//!
//! Cloudflare Access guards every Worker of the account by one rule (docs/ops/hub.md, "Apps"), whose policy
//! has the addresses of the people who may sign in. A rule for one Worker goes before it: one that lets
//! everybody in opens that app. Both are changed here and nowhere else, and only where the account's token
//! may: without that permission ([`Refusal::Gate`]) they are set by hand, and everything else works as before.
//!
//! What a person set by hand is never written over: a rule that isn't plainly one of these two is refused.

use serde_json::{Value, json};

use super::cloudflare::{Account, Body, Host, Refusal, server_of};

/// The most pages of rules that are read. An account of apps alone has a rule or two each.
const PAGES: usize = 20;

/// What a list was changed to, and what is left to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    /// The guard of all apps, whose sign-ins are to be ended when somebody was taken off.
    pub guard: String,
    pub changed: bool,
}

/// The list as Cloudflare has it.
pub struct Guard {
    id: String,
    /// Where its policy is.
    policy: String,
    now: Value,
}

fn said(why: &str) -> Refusal {
    Refusal::Said(why.to_owned())
}

/// The things a rule guards, as Cloudflare names them.
fn guards<'a>(rule: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    let all = rule["destinations"].as_array().into_iter().flatten();
    all.filter(move |one| one["type"] == kind)
}

fn lets_everybody_in(rule: &Value) -> bool {
    let everybody = |policy: &Value| {
        policy["decision"] == "bypass"
            && policy["include"]
                .as_array()
                .is_some_and(|all| all.iter().any(|one| one["everyone"].is_object()))
    };
    let policies = rule["policies"].as_array();
    policies.is_some_and(|all| !all.is_empty() && all.iter().all(everybody))
}

fn addresses(policy: &Value) -> Vec<String> {
    let all = policy["include"].as_array().into_iter().flatten();
    let mut all: Vec<String> = all
        .filter_map(|one| one["email"]["email"].as_str())
        .map(str::to_lowercase)
        .collect();
    all.sort();
    all.dedup();
    all
}

impl Guard {
    /// The addresses on it, sorted.
    pub fn listed(&self) -> Vec<String> {
        addresses(&self.now)
    }

    /// Whether it lets in anybody but by their address.
    fn others(&self) -> bool {
        let all = self.now["include"].as_array();
        all.is_some_and(|all| all.iter().any(|one| one["email"]["email"].is_null()))
    }
}

impl<H: Host> Account<H> {
    async fn access(&self, method: &'static str, path: &str, body: Body) -> Result<Value, Refusal> {
        let path = format!("/access{path}");
        let answer = self.ask(method, &path, &self.token, body).await;
        answer.map_err(|refusal| match refusal {
            Refusal::Key => Refusal::Gate,
            other => other,
        })
    }

    /// Every rule about who gets in.
    pub async fn rules(&self) -> Result<Vec<Value>, Refusal> {
        let mut all: Vec<Value> = Vec::new();
        for page in 1..=PAGES {
            let path = format!("/apps?per_page=50&page={page}");
            let found = self.access("GET", &path, Body::None).await?;
            let found = found.as_array().ok_or(Refusal::Silent)?;
            // The end, or an answer that takes no notice of the page.
            if found.is_empty() || all.iter().any(|known| known["id"] == found[0]["id"]) {
                return Ok(all);
            }
            all.extend(found.iter().cloned());
        }
        Err(said("too many rules"))
    }

    /// The guard of all apps, with its list.
    pub async fn guard(&self) -> Result<Guard, Refusal> {
        let rules = self.rules().await?;
        let mut of_all = rules
            .iter()
            .filter(|rule| guards(rule, "all_workers").next().is_some());
        let (Some(rule), None) = (of_all.next(), of_all.next()) else {
            return Err(said("no sign-in for all apps is set up there"));
        };
        let id = rule["id"].as_str().ok_or(Refusal::Silent)?.to_owned();
        let policies = rule["policies"].as_array().cloned().unwrap_or_default();
        let [policy] = policies.as_slice() else {
            return Err(said("its sign-in for all apps has more than one rule"));
        };
        let at = policy["id"].as_str().ok_or(Refusal::Silent)?;
        // One that other rules may use too has an address of its own.
        let policy = if policy["reusable"] == true {
            format!("/policies/{at}")
        } else {
            format!("/apps/{id}/policies/{at}")
        };
        let now = self.access("GET", &policy, Body::None).await?;
        if now["decision"] != "allow" {
            return Err(said("its sign-in for all apps isn't a list of people"));
        }
        Ok(Guard { id, policy, now })
    }

    /// Makes `people` the list: nobody else gets in. Never an empty one, which Cloudflare has no rule for.
    pub async fn admit(&self, guard: &Guard, people: &[String]) -> Result<Listed, Refusal> {
        let listed = |changed| Listed {
            guard: guard.id.clone(),
            changed,
        };
        if people.is_empty() {
            return Err(said("nobody here has an address"));
        }
        if guard.listed() == people && !guard.others() {
            return Ok(listed(false));
        }
        // The call takes the place of the whole policy, so the rest of it is sent as it was.
        let mut new = guard.now.clone();
        let fields = new.as_object_mut().ok_or(Refusal::Silent)?;
        for theirs in [
            "id",
            "uid",
            "created_at",
            "updated_at",
            "app_count",
            "reusable",
        ] {
            fields.remove(theirs);
        }
        let include: Vec<Value> = people
            .iter()
            .map(|one| json!({ "email": { "email": one } }))
            .collect();
        fields.insert("include".to_owned(), include.into());
        let body = Body::Json(new);
        let after = self.access("PUT", &guard.policy, body).await?;
        if addresses(&after) != people {
            return Err(Refusal::Silent);
        }
        Ok(listed(true))
    }

    /// Ends every sign-in that was given for the apps. Whoever is on the list signs in again.
    pub async fn sign_out_all(&self, guard: &str) -> Result<(), Refusal> {
        let path = format!("/apps/{guard}/revoke_tokens");
        let body = Body::Json(json!({}));
        self.access("POST", &path, body).await.map(drop)
    }

    /// Cloudflare's id of the app's Worker, and the rules that are for it alone.
    async fn own_rules(&self, name: &str) -> Result<(String, Vec<Value>), Refusal> {
        let found = self.own("GET", "/scripts", Body::None).await?;
        let mut all = found.as_array().into_iter().flatten();
        let worker = all.find(|script| script["id"] == name);
        let worker = worker.and_then(|script| script["tag"].as_str());
        let worker = worker.ok_or(Refusal::Gone)?.to_owned();
        let mut rules = self.rules().await?;
        rules.retain(|rule| guards(rule, "worker").any(|one| one["worker_id"] == *worker));
        Ok((worker, rules))
    }

    /// Whether a rule lets everybody into the app called `name`.
    pub async fn is_for_all(&self, name: &str) -> Result<bool, Refusal> {
        let (_, rules) = self.own_rules(name).await?;
        Ok(rules.iter().any(lets_everybody_in))
    }

    /// Lets everybody into the app called `name`, or only the people on the list.
    pub async fn for_all(&self, name: &str, title: &str, all: bool) -> Result<(), Refusal> {
        let (worker, rules) = self.own_rules(name).await?;
        let alone = |rule: &Value| {
            lets_everybody_in(rule) && rule["destinations"].as_array().map(Vec::len) == Some(1)
        };
        if !rules.iter().all(alone) {
            return Err(said("a rule for this app was set up there by hand"));
        }
        if !all {
            for rule in &rules {
                let id = rule["id"].as_str().ok_or(Refusal::Silent)?;
                let path = format!("/apps/{id}");
                match self.access("DELETE", &path, Body::None).await {
                    Ok(_) | Err(Refusal::Gone) => {}
                    Err(refusal) => return Err(refusal),
                }
            }
            return Ok(());
        }
        if !rules.is_empty() {
            return Ok(());
        }
        let title: String = title.chars().take(60).collect();
        let rule = json!({
            "type": "self_hosted",
            "name": format!("{title}, open to everyone"),
            "destinations": [{ "type": "worker", "worker_id": worker }],
            "app_launcher_visible": false,
            "policies": [{ "name": "Everyone", "decision": "bypass", "include": [{ "everyone": {} }] }],
        });
        self.access("POST", "/apps", Body::Json(rule))
            .await
            .map(drop)
    }

    /// Deletes what people saved in the app called `name`, for good: the Worker that has it. The app's next
    /// version with a server makes a new one.
    pub async fn wipe(&self, name: &str) -> Result<(), Refusal> {
        // The app's front names it, and is off the internet by now.
        let path = format!("/scripts/{}?force=true", server_of(name));
        match self.own("DELETE", &path, Body::None).await {
            Ok(_) | Err(Refusal::Gone) => Ok(()),
            Err(refusal) => Err(refusal),
        }
    }
}
