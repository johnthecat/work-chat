//! The demo's invented company, people and conversations. Nothing here is
//! real: names, chats and pictures are made up for screenshots.

use serde_json::{Value, json};

use super::pictures::Picture;

pub(super) const SERVER: &str = "acme.example";
/// The signed-in user.
pub(super) const ME: &str = "alex";

/// Everyone, by the local part of their user ID, with the ID of their face
/// in Personified (pictures::faces), picked by its gender and age labels.
pub(super) const PEOPLE: &[(&str, &str, &str)] = &[
    ("alex", "Alex Morgan", "0090"),
    ("maya", "Maya Chen", "0003"),
    ("jonas", "Jonas Weber", "0018"),
    ("priya", "Priya Nair", "0001"),
    ("lucas", "Lucas Moreau", "0184"),
    ("amara", "Amara Okafor", "0013"),
    ("kenji", "Kenji Sato", "0104"),
    ("sofia", "Sofia Rossi", "0019"),
    ("daniel", "Daniel Kim", "0035"),
    ("elena", "Elena Petrova", "0040"),
    ("omar", "Omar Haddad", "0010"),
];

/// Who is around: online now, or minutes since they were last active.
pub(super) fn last_active(local: &str) -> Option<u64> {
    match local {
        "maya" | "priya" | "jonas" | "lucas" | "sofia" | "alex" => None,
        "amara" => Some(8),
        "kenji" => Some(25),
        "daniel" => Some(130),
        "elena" => Some(190),
        _ => Some(26 * 60),
    }
}

pub(super) fn user_id(local: &str) -> String {
    format!("@{local}:{SERVER}")
}

pub(super) fn name_of(local: &str) -> &'static str {
    PEOPLE.iter().find(|(id, ..)| *id == local).map_or("Someone", |(_, name, _)| name)
}

/// The media name of someone's photo.
pub(super) fn face_of(local: &str) -> String {
    format!("face-{local}")
}

pub(super) fn mxc(media: &str) -> String {
    format!("mxc://{SERVER}/{media}")
}

/// One room as the fake server keeps it.
#[derive(Default)]
pub(super) struct Chat {
    pub id: String,
    pub name: Option<&'static str>,
    pub topic: Option<&'static str>,
    pub avatar: Option<&'static str>,
    /// A direct chat with this person.
    pub dm: Option<&'static str>,
    pub members: Vec<&'static str>,
    /// Members beyond `members`, counted but not listed.
    pub more_members: u64,
    pub is_space: bool,
    pub children: Vec<String>,
    /// Rooms the space lists that the user has not joined.
    pub unjoined: Vec<(String, &'static str, &'static str, u64)>,
    pub parent: Option<String>,
    pub favourite: bool,
    pub muted: bool,
    /// Only admins post (announcements).
    pub admins_only: bool,
    pub pinned: Vec<String>,
    pub events: Vec<Value>,
    /// Messages at the end the user has not read.
    pub unread: usize,
    /// People whose read receipt sits on the latest message.
    pub seen_by: Vec<&'static str>,
    pub typing: Vec<&'static str>,
    next: usize,
    /// Milliseconds since the epoch that `post` counts back from.
    pub now: u64,
}

impl Chat {
    fn new(slug: &str, now: u64) -> Self {
        Self { id: format!("!{slug}:{SERVER}"), members: vec![ME], now, ..Self::default() }
    }

    fn group(slug: &str, name: &'static str, members: &[&'static str], now: u64) -> Self {
        let mut chat = Self::new(slug, now);
        chat.name = Some(name);
        chat.members.extend_from_slice(members);
        chat
    }

    pub fn direct(with: &'static str, now: u64) -> Self {
        let mut chat = Self::new(&format!("dm-{with}"), now);
        chat.dm = Some(with);
        chat.members.push(with);
        chat
    }

    fn slug(&self) -> &str {
        self.id.trim_start_matches('!').split(':').next().unwrap_or_default()
    }

    pub fn last_timestamp(&self) -> u64 {
        self.events.last().and_then(|event| event["origin_server_ts"].as_u64()).unwrap_or(0)
    }

    /// Add an event `minutes` before now; returns its ID.
    pub fn post(&mut self, from: &str, minutes: f64, kind: &str, content: Value) -> String {
        self.next += 1;
        let id = format!("${}-{}", self.slug(), self.next);
        let timestamp = self.now - (minutes * 60_000.) as u64;
        self.events.push(json!({
            "type": kind,
            "event_id": id,
            "sender": user_id(from),
            "origin_server_ts": timestamp,
            "content": content,
        }));
        id
    }

    pub fn text(&mut self, from: &str, minutes: f64, body: &str) -> String {
        self.post(from, minutes, "m.room.message", json!({ "msgtype": "m.text", "body": body }))
    }

    fn rich(&mut self, from: &str, minutes: f64, body: &str, html: &str) -> String {
        let content = json!({
            "msgtype": "m.text",
            "body": body,
            "format": "org.matrix.custom.html",
            "formatted_body": html,
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn reply(&mut self, from: &str, minutes: f64, to: &str, body: &str) -> String {
        let content = json!({
            "msgtype": "m.text",
            "body": body,
            "m.relates_to": { "m.in_reply_to": { "event_id": to } },
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn react(&mut self, from: &str, minutes: f64, to: &str, key: &str) {
        let content = json!({ "m.relates_to": { "rel_type": "m.annotation", "event_id": to, "key": key } });
        self.post(from, minutes, "m.reaction", content);
    }

    fn reacts(&mut self, to: &str, key: &str, people: &[&str], minutes: f64) {
        for who in people {
            self.react(who, minutes, to, key);
        }
    }

    /// A message that starts by mentioning someone.
    fn mention(&mut self, from: &str, minutes: f64, who: &str, rest: &str) -> String {
        let name = name_of(who).split(' ').next().unwrap_or_default();
        let content = json!({
            "msgtype": "m.text",
            "body": format!("{name}{rest}"),
            "format": "org.matrix.custom.html",
            "formatted_body": format!("<a href=\"https://matrix.to/#/{}\">{name}</a>{rest}", user_id(who)),
            "m.mentions": { "user_ids": [user_id(who)] },
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn image(&mut self, from: &str, minutes: f64, picture: &Picture, caption: &str) -> String {
        let content = json!({
            "msgtype": "m.image",
            "body": caption,
            "filename": format!("{}.png", picture.name),
            "url": mxc(&picture.name),
            "info": { "mimetype": "image/png", "w": picture.width, "h": picture.height, "size": picture.png.len() },
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn file(&mut self, from: &str, minutes: f64, name: &str, size: u64) -> String {
        let content = json!({
            "msgtype": "m.file",
            "body": name,
            "url": mxc("press-kit"),
            "info": { "mimetype": "application/pdf", "size": size },
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn voice(&mut self, from: &str, minutes: f64, seconds: u64) -> String {
        // A speech-like envelope: syllables rising and falling.
        let waveform: Vec<u64> = Vec::from_fn(60, |i| {
            let i = i as f64;
            let level = 0.45 + 0.35 * (i * 0.9).sin() * (i * 0.23).cos() + 0.15 * (i * 2.7).sin();
            (level.clamp(0.08, 1.) * 1024.) as u64
        });
        let content = json!({
            "msgtype": "m.audio",
            "body": "Voice message",
            "url": mxc("voice"),
            "info": { "mimetype": "audio/ogg", "duration": seconds * 1000, "size": 48_000 },
            "org.matrix.msc1767.audio": { "duration": seconds * 1000, "waveform": waveform },
            "org.matrix.msc3245.voice": {},
        });
        self.post(from, minutes, "m.room.message", content)
    }

    fn poll(&mut self, from: &str, minutes: f64, question: &str, answers: &[&str]) -> String {
        let answers: Vec<Value> = answers
            .iter()
            .enumerate()
            .map(|(i, text)| json!({ "id": format!("a{i}"), "org.matrix.msc1767.text": text }))
            .collect();
        let content = json!({
            "org.matrix.msc3381.poll.start": {
                "question": { "org.matrix.msc1767.text": question },
                "kind": "org.matrix.msc3381.poll.disclosed",
                "max_selections": 1,
                "answers": answers,
            },
            "org.matrix.msc1767.text": question,
        });
        self.post(from, minutes, "org.matrix.msc3381.poll.start", content)
    }

    fn vote(&mut self, from: &str, minutes: f64, poll: &str, answer: usize) {
        let content = json!({
            "m.relates_to": { "rel_type": "m.reference", "event_id": poll },
            "org.matrix.msc3381.poll.response": { "answers": [format!("a{answer}")] },
        });
        self.post(from, minutes, "org.matrix.msc3381.poll.response", content);
    }

    fn in_thread(&mut self, from: &str, minutes: f64, root: &str, body: &str) -> String {
        let last = self
            .events
            .iter()
            .rev()
            .find(|event| event["content"]["m.relates_to"]["event_id"] == root)
            .and_then(|event| event["event_id"].as_str())
            .unwrap_or(root)
            .to_owned();
        let content = json!({
            "msgtype": "m.text",
            "body": body,
            "m.relates_to": {
                "rel_type": "m.thread",
                "event_id": root,
                "is_falling_back": true,
                "m.in_reply_to": { "event_id": last },
            },
        });
        self.post(from, minutes, "m.room.message", content)
    }
}

/// Every room, with its history up to `now` (milliseconds since the epoch).
pub(super) fn all(now: u64, pictures: &[Picture]) -> Vec<Chat> {
    let picture = |name: &str| pictures.iter().find(|p| p.name == name).expect("a drawn picture");

    let mut design = Chat::group("design", "Design Review", &["maya", "lucas", "priya", "amara"], now);
    design.topic = Some("Weekly critique of everything we ship");
    let hello = design.text("maya", 312., "Morning! The new onboarding flow is up for review 👀");
    design.text("lucas", 305., "The step indicator is so much clearer now");
    let smaller = design.text(
        "priya",
        290.,
        "Could the welcome illustration be a bit smaller? On 13-inch laptops it pushes the button below the fold.",
    );
    let catch = design.reply("maya", 284., &smaller, "Good catch, trying 80% now");
    design.reacts(&smaller, "👍", &["lucas", ME], 283.);
    design.react("priya", 283., &catch, "❤️");
    design.react("lucas", 300., &hello, "👀");
    design.text(ME, 270., "Love the new empty states 👏");
    let palette = design.image(
        "maya",
        95.,
        picture("palette"),
        "Palette for the marketing site. Coral is the new accent. Thoughts?",
    );
    design.reacts(&palette, "🔥", &["amara", "lucas"], 90.);
    design.react("priya", 90., &palette, "😍");
    design.text("amara", 88., "Coral is 🔥 It'll pop on the launch banners");
    design.text("lucas", 80., "Shipping the tokens to the design system this afternoon");
    design.mention("maya", 41., ME, ", can you sign off on the final icons before 5?");
    design.text(ME, 37., "On it. Looks great, let's lock it in for launch 🚀");
    design.seen_by = vec!["maya", "lucas", "amara"];

    let mut engineering =
        Chat::group("engineering", "Engineering", &["jonas", "kenji", "lucas", "elena", "daniel"], now);
    engineering.topic = Some("Builds, deploys and everything in between");
    engineering.more_members = 7;
    engineering.text("kenji", 400., "Heads up: staging moves to the new Postgres tonight 🐘");
    engineering.rich(
        "jonas",
        390.,
        "Migration is ready. Run it with:\n\ncargo run -p migrate -- --to 42",
        "Migration is ready. Run it with:<pre><code>cargo run -p migrate -- --to 42</code></pre>",
    );
    let green = engineering.text("elena", 375., "Regression suite is green on staging ✅");
    engineering.reacts(&green, "🎉", &["kenji", "jonas", ME], 370.);
    let checklist = engineering.rich(
        "jonas",
        240.,
        "Release 2.4 checklist:\n1. Freeze main\n2. Tag the build\n3. Smoke test\n4. Roll out to 10%, then everyone",
        "<strong>Release 2.4 checklist</strong><ol><li>Freeze main</li><li>Tag the build</li>\
         <li>Smoke test</li><li>Roll out to 10%, then everyone</li></ol>",
    );
    engineering.in_thread("kenji", 236., &checklist, "Build is tagged");
    engineering.in_thread("elena", 220., &checklist, "Smoke test passed on all three platforms");
    engineering.in_thread(ME, 200., &checklist, "Rolling out to 10% now");
    engineering.in_thread("jonas", 150., &checklist, "No errors so far, going to 100%");
    engineering.pinned.push(checklist);
    let toggle = engineering.text("lucas", 40., "Who broke the dark mode toggle? 😅");
    engineering.reply("jonas", 37., &toggle, "Guilty. The fix is in review");
    let live = engineering.text("kenji", 12., "2.4 is live for everyone 🚀");
    engineering.reacts(&live, "🚀", &[ME, "lucas", "elena"], 11.);
    engineering.text("daniel", 9., "Fantastic work, team 👏");
    engineering.text("elena", 5., "Error rate is flat. Nice and boring");
    engineering.unread = 2;

    let mut launch =
        Chat::group("launch", "Launch Week 🚀", &["priya", "amara", "daniel", "maya", "omar", "sofia"], now);
    launch.topic = Some("Everything for the 2.0 launch");
    launch.text("priya", 1500., "Six days to launch! Waitlist signups so far:");
    let signups = launch.image("priya", 1499., picture("signups"), "Waitlist signups, last 12 weeks");
    launch.reacts(&signups, "📈", &["amara", "daniel", "omar"], 1495.);
    launch.text("amara", 1490., "That curve 😍");
    launch.text("amara", 70., "The press kit is ready. It goes out to journalists tomorrow morning");
    launch.file("amara", 69., "Acme-press-kit.pdf", 4_200_000);
    launch.text("omar", 50., "Three partners want to co-announce. I'll share the list by Thursday");
    let poll = launch.poll(
        "daniel",
        45.,
        "Where should we celebrate the launch?",
        &["Rooftop terrace 🌇", "The office, with pizza 🍕", "Bowling night 🎳"],
    );
    for (who, answer) in [("priya", 0), ("amara", 0), ("maya", 2), ("omar", 0), ("sofia", 1), (ME, 0)] {
        launch.vote(who, 40., &poll, answer);
    }
    let dry_run = launch.text(ME, 33., "Great. Let's do a dry run of the demo on Wednesday");
    launch.reply("priya", 21., &dry_run, "Booked: Wednesday 11:00, big room");
    launch.seen_by = vec!["amara", "omar"];

    let mut announcements = Chat::group("announcements", "Announcements", &["daniel"], now);
    announcements.topic = Some("Company news. Only admins post here");
    announcements.more_members = 38;
    announcements.admins_only = true;
    let welcome = announcements.text("daniel", 4300., "Please welcome Elena and Omar to the team! 🎉");
    announcements.reacts(&welcome, "🎉", &["maya", "jonas", "priya", "lucas", ME], 4290.);
    announcements.reacts(&welcome, "👋", &["amara", "kenji"], 4290.);
    let all_hands = announcements.rich(
        "daniel",
        130.,
        "All-hands this Friday at 16:00 in the big room. Pizza is on us 🍕",
        "<strong>All-hands this Friday at 16:00</strong> in the big room. Pizza is on us 🍕",
    );
    announcements.reacts(&all_hands, "🍕", &["maya", "jonas", "lucas", "amara", "kenji"], 120.);
    announcements.reacts(&all_hands, "🎉", &["priya", "sofia", "omar"], 120.);
    announcements.unread = 1;

    let mut random = Chat::group(
        "random",
        "Random",
        &["maya", "jonas", "priya", "lucas", "amara", "kenji", "sofia", "daniel", "elena", "omar"],
        now,
    );
    random.topic = Some("Lunch plans, pets and everything else");
    random.more_members = 28;
    random.muted = true;
    let sunset = random.image("sofia", 2900., picture("offsite"), "Sunset from the team offsite 🏔️");
    random.reacts(&sunset, "😍", &["maya", "lucas", "amara", "omar"], 2895.);
    random.text("omar", 2890., "Wow, where was that?");
    random.text("sofia", 2888., "Lake cabin, two hours north. We're going back in spring!");
    random.text("lucas", 95., "Ramen at 12:30? 🍜");
    random.text("amara", 93., "Count me in");
    random.text("kenji", 92., "Me too");
    random.text("maya", 90., "Save me a seat!");
    random.text("jonas", 89., "🙋");
    random.unread = 4;

    let mut support = Chat::group("support", "Customer Escalations", &["sofia", "elena", "jonas"], now);
    support.topic = Some("Tickets that need an engineer");
    support.text("sofia", 180., "Ticket 4821: CSV export times out for very large workspaces");
    support.text("elena", 170., "Reproduced it with 200k rows. Filing a bug");
    support.text("jonas", 160., "It's the query planner. The fix is small, I'll take it");
    support.text("sofia", 25., "The customer confirmed the fix works 🙌");
    support.text("sofia", 24., "Closing the ticket");
    support.unread = 2;

    let mut maya = Chat::direct("maya", now);
    maya.favourite = true;
    maya.text(ME, 1600., "Are we still on for the user interviews tomorrow?");
    maya.text("maya", 1590., "Yes! 10:00, I booked the small meeting room");
    maya.text("maya", 1589., "I'll bring the prototype on the iPad");
    maya.text("maya", 60., "Interviews went really well. People loved the new search");
    maya.text(ME, 55., "Amazing! Let's write up the notes today");
    maya.seen_by = vec!["maya"];

    let mut priya = Chat::direct("priya", now);
    priya.favourite = true;
    priya.text("priya", 16., "Do you have 15 minutes to go over the launch timeline?");
    priya.text(ME, 15., "Sure, give me five");
    priya.seen_by = vec!["priya"];
    priya.typing = vec!["priya"];

    let mut jonas = Chat::direct("jonas", now);
    jonas.text("jonas", 75., "Could you look at my PR when you have a minute? It's the sync refactor");
    jonas.text(ME, 70., "Sure, after lunch");
    jonas.voice("jonas", 18., 27);
    jonas.unread = 1;

    let mut sofia = Chat::direct("sofia", now);
    sofia.text("sofia", 140., "A customer asked about SSO. Is it on the roadmap?");
    sofia.text("sofia", 139., "No rush, a rough timeline is enough");
    sofia.unread = 2;

    let mut daniel = Chat::direct("daniel", now);
    let demo = daniel.text("daniel", 1450., "Great demo today. The board loved it 👏");
    daniel.text(ME, 1440., "Thank you! The whole team made it happen");
    daniel.react("daniel", 1439., &demo, "🙌");
    daniel.seen_by = vec!["daniel"];

    let mut kenji = Chat::direct("kenji", now);
    kenji.text("kenji", 2950., "The new laptops arrived. I'll set yours up on Monday");
    let thanks = kenji.text(ME, 2940., "Thanks, Kenji!");
    kenji.react("kenji", 2939., &thanks, "👍");

    let mut elena = Chat::direct("elena", now);
    elena.text("elena", 5800., "Do you have a test account I could borrow for the new billing flow?");
    elena.text(ME, 5790., "Sure, I'll set one up after standup");
    elena.text("elena", 5780., "Thanks! 🙏");

    let mut acme = Chat::group("acme", "Acme", &["maya", "jonas", "priya", "lucas", "amara", "kenji", "daniel"], now);
    acme.is_space = true;
    acme.topic = Some("Everything at Acme");
    acme.avatar = Some("acme-logo");
    acme.more_members = 32;
    acme.unjoined = vec![
        (format!("!hiring:{SERVER}"), "Hiring", "Open roles and interview loops", 9),
        (format!("!book-club:{SERVER}"), "Book Club 📚", "This month: a novel about lighthouses", 14),
    ];
    let mut chats = vec![design, engineering, launch, announcements, random, support];
    for chat in &mut chats {
        chat.parent = Some(acme.id.clone());
        acme.children.push(chat.id.clone());
    }
    acme.text("daniel", 20_000., "Welcome to the Acme space 👋");
    chats.extend([acme, maya, priya, jonas, sofia, daniel, kenji, elena]);
    chats
}

/// A long, busy chat for the frame benchmark (the app's demo bench): a
/// timeline far taller than the window, of every kind of message the
/// others have, so scrolling it lays out and draws all of them.
pub(super) fn long(now: u64, pictures: &[Picture]) -> Chat {
    const LINES: &[&str] = &[
        "Morning! Standup in five",
        "Pushed the fix for the flaky login test, CI is green again ✅",
        "Can someone look at the migration before I merge? It touches the billing tables, so I'd rather have a second pair of eyes on the rollback path. The plan is to backfill in batches of ten thousand rows, then flip the reads over once the counts match.",
        "👍",
        "Lunch?",
        "The dashboard numbers look off for Tuesday, I think the timezone conversion is happening twice somewhere between the exporter and the chart.",
        "Agreed, let's ship it",
        "I'll write up the incident notes this afternoon. Short version: the cache warmed with stale keys after the deploy, and the fallback path wasn't rate limited, so the database took the whole load for about four minutes.",
        "Thanks for the quick review 🙏",
        "Does anyone remember why we pinned that dependency?",
        "Because the next minor changed the default timeout and broke uploads over slow connections",
        "Ah right, makes sense. Leaving a comment on the pin then.",
    ];
    let people = ["maya", "jonas", "priya", "lucas", "amara", "kenji", "sofia", "daniel"];
    let mut chat = Chat::group("long", "Platform Team", &people, now);
    chat.topic = Some("Everything platform: deploys, incidents, reviews");
    let picture = |name: &str| pictures.iter().find(|p| p.name == name).expect("a drawn picture");
    let mut earlier: Vec<String> = Vec::new();
    for ix in 0..400usize {
        let from = if ix % 7 == 3 { ME } else { people[ix * 5 % people.len()] };
        let minutes = (400 - ix) as f64 * 9.;
        let line = LINES[ix * 7 % LINES.len()];
        let id = match ix % 23 {
            5 => chat.image(from, minutes, picture(["offsite", "signups", "palette"][ix % 3]), line),
            9 => chat.file(from, minutes, "deploy-runbook.pdf", 482_113),
            13 => chat.voice(from, minutes, 14 + (ix % 40) as u64),
            17 if !earlier.is_empty() => {
                let to = earlier[ix % earlier.len()].clone();
                chat.reply(from, minutes, &to, line)
            }
            19 => chat.mention(from, minutes, people[ix % people.len()], ", can you take a look?"),
            _ => chat.text(from, minutes, line),
        };
        if ix % 4 == 0 {
            chat.react(people[(ix + 1) % people.len()], minutes - 0.5, &id, ["👍", "🎉", "👀", "❤️"][ix % 4]);
        }
        if ix % 11 == 0 {
            chat.reacts(&id, "🔥", &people[..3], minutes - 1.);
        }
        earlier.push(id);
    }
    chat.seen_by = vec!["maya", "jonas"];
    chat
}

/// Things that happen while the demo runs, `seconds` after it starts.
pub(super) enum Happening {
    Typing { room: &'static str, who: &'static [&'static str] },
    Says { room: &'static str, from: &'static str, body: &'static str },
}

pub(super) const SCRIPT: &[(u64, Happening)] = {
    use Happening::{Says, Typing};
    &[
        (4, Typing { room: "design", who: &["maya"] }),
        (9, Says { room: "design", from: "maya", body: "Uploaded the final icons to the shared library ✨" }),
        (9, Typing { room: "design", who: &[] }),
        (15, Typing { room: "dm-jonas", who: &["jonas"] }),
        (19, Says { room: "dm-jonas", from: "jonas", body: "No rush btw 🙂" }),
        (19, Typing { room: "dm-jonas", who: &[] }),
        (28, Says { room: "launch", from: "amara", body: "Two big tech blogs confirmed coverage 🙌" }),
        (40, Says { room: "engineering", from: "kenji", body: "Dashboards look great after the deploy 📊" }),
        (55, Typing { room: "random", who: &["lucas", "amara"] }),
        (60, Says { room: "random", from: "lucas", body: "The ramen place has a new spicy menu 🌶️" }),
        (61, Typing { room: "random", who: &[] }),
        (75, Says { room: "dm-sofia", from: "sofia", body: "Also, the customer said they love the new dark mode" }),
        (95, Says { room: "announcements", from: "daniel", body: "Reminder: all-hands today at 16:00" }),
        (120, Says { room: "dm-priya", from: "priya", body: "OK, I'm in the small room whenever you're ready" }),
        (120, Typing { room: "dm-priya", who: &[] }),
    ]
};
