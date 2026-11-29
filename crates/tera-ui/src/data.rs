use crate::jobs::Job;
use crate::theme::{self, Palette};
use crate::Paths;
use eframe::egui;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use std::time::Instant;
use tera_datacenter::{Address, DataCenter, Node, RefIndex, Value};

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Overview,
    Tree,
    Query,
    References,
    Names,
    Keys,
    Verify,
    Export,
    Import,
    Edits,
}

const VIEWS: &[(View, &str)] = &[
    (View::Overview, "Overview"),
    (View::Tree, "Tree"),
    (View::Query, "Query"),
    (View::References, "References"),
    (View::Names, "Names"),
    (View::Keys, "Keys"),
    (View::Verify, "Verify"),
    (View::Export, "Export"),
    (View::Import, "Import"),
    (View::Edits, "Edits"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportFormat {
    Xml,
    Json,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ExportScope {
    WholeFile,
    Sheet,
    Query,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum JobKind {
    Export,
    Import,
    Verify,
    Save,
}

#[derive(Clone)]
enum Op {
    Set { attribute: String, value: String },
    RemoveAttribute { attribute: String },
    InsertChild { name: String },
    Clone,
    RemoveNode,
}

impl Op {
    fn describe(&self) -> String {
        match self {
            Op::Set { attribute, value } => format!("{attribute} = {value}"),
            Op::RemoveAttribute { attribute } => format!("remove attribute {attribute}"),
            Op::InsertChild { name } => format!("add child <{name}>"),
            Op::Clone => "clone node".into(),
            Op::RemoveNode => "delete node".into(),
        }
    }
}

#[derive(Clone)]
struct Edit {
    select: String,
    op: Op,
}

struct TreeRow {
    address: Address,
    depth: usize,
    has_children: bool,
    overflow: bool,
}

#[derive(Default)]
struct Intents {
    navigate: Option<Address>,
    asset_open: Option<String>,
    query: Option<String>,
}

impl Intents {
    fn merge(&mut self, other: Intents) {
        self.navigate = other.navigate.or(self.navigate.take());
        self.asset_open = other.asset_open.or(self.asset_open.take());
        self.query = other.query.or(self.query.take());
    }
}

pub struct DataTab {
    pending_open: Option<PathBuf>,
    pending_query: Option<String>,
    file: Option<PathBuf>,
    center: Option<Arc<DataCenter>>,
    sheets: Vec<(String, u64, u64)>,
    sheet_filter: String,
    view: View,
    selected: Option<Address>,
    expanded: HashSet<Address>,
    tree_rows: Vec<TreeRow>,
    tree_dirty: bool,
    query: String,
    results: Vec<Address>,
    query_ms: f64,
    names_filter: String,
    resolve_id: String,
    refs: Option<Arc<RefIndex>>,
    ref_job: Option<Receiver<Arc<RefIndex>>>,
    edits: Vec<Edit>,
    edit_attribute: String,
    edit_value: String,
    export_format: ExportFormat,
    export_scope: ExportScope,
    export_sheet: String,
    export_merge: bool,
    import_template: Option<PathBuf>,
    job: Option<Job>,
    job_kind: Option<JobKind>,
    verify_output: String,
    open_error: Option<String>,
    pending_asset: Option<String>,
}

impl Default for DataTab {
    fn default() -> Self {
        Self {
            pending_open: None,
            pending_query: None,
            file: None,
            center: None,
            sheets: Vec::new(),
            sheet_filter: String::new(),
            view: View::Overview,
            selected: None,
            expanded: HashSet::new(),
            tree_rows: Vec::new(),
            tree_dirty: true,
            query: String::new(),
            results: Vec::new(),
            query_ms: 0.0,
            names_filter: String::new(),
            resolve_id: String::new(),
            refs: None,
            ref_job: None,
            edits: Vec::new(),
            edit_attribute: String::new(),
            edit_value: String::new(),
            export_format: ExportFormat::Xml,
            export_scope: ExportScope::WholeFile,
            export_sheet: String::new(),
            export_merge: true,
            import_template: None,
            job: None,
            job_kind: None,
            verify_output: String::new(),
            open_error: None,
            pending_asset: None,
        }
    }
}

impl DataTab {
    pub fn take_asset_request(&mut self) -> Option<String> {
        self.pending_asset.take()
    }

    pub fn request(&mut self, path: Option<PathBuf>, query: Option<String>) {
        self.pending_open = path;
        self.pending_query = query;
    }

    fn open(&mut self, path: PathBuf, status: &mut String) {
        let started = Instant::now();
        match DataCenter::open(&path) {
            Ok(center) => {
                let mut counts: std::collections::BTreeMap<String, (u64, u64)> =
                    std::collections::BTreeMap::new();
                if let Ok(root) = center.root() {
                    for child in root.children() {
                        if let Ok(name) = child.name() {
                            let entry = counts.entry(name.to_string()).or_insert((0, 0));
                            entry.0 += 1;
                            entry.1 += u64::from(child.child_count());
                        }
                    }
                }
                *status = format!(
                    "{} loaded in {:.2}s · {} nodes · {} attributes",
                    path.display(),
                    started.elapsed().as_secs_f32(),
                    center.node_count(),
                    center.attribute_count()
                );
                self.sheets = counts
                    .into_iter()
                    .map(|(name, (nodes, records))| (name, nodes, records))
                    .collect();
                self.center = Some(Arc::new(center));
                self.file = Some(path);
                self.open_error = None;
                self.selected = None;
                self.expanded.clear();
                self.tree_dirty = true;
                self.results.clear();
                self.refs = None;
                self.ref_job = None;
                self.verify_output.clear();
            }
            Err(error) => {
                self.open_error = Some(error.to_string());
                *status = format!("error: {error}");
            }
        }
    }

    fn run_query(&mut self) {
        let Some(center) = &self.center else {
            return;
        };
        let started = Instant::now();
        self.results.clear();
        self.selected = None;
        let Ok(root) = center.root() else { return };
        if let Ok(nodes) = tera_datacenter::query(root, &self.query) {
            self.results = nodes.iter().take(5000).map(Node::address).collect();
        }
        self.query_ms = started.elapsed().as_secs_f64() * 1000.0;
    }

    fn ensure_refs(&mut self) {
        if self.refs.is_some() || self.ref_job.is_some() {
            return;
        }
        let Some(center) = self.center.clone() else {
            return;
        };
        let (sender, receiver) = channel();
        std::thread::spawn(move || {
            let index = Arc::new(RefIndex::build(&center));
            let _ = sender.send(index);
        });
        self.ref_job = Some(receiver);
    }

    pub fn ui(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        paths: &Paths,
        status: &mut String,
    ) {
        if let Some(path) = self.pending_open.take() {
            self.open(path, status);
            if let Some(query) = self.pending_query.take() {
                self.query = query;
                self.view = View::Query;
                self.run_query();
            }
        }
        if let Some(receiver) = &self.ref_job {
            if let Ok(index) = receiver.try_recv() {
                self.refs = Some(index);
                self.ref_job = None;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(120));
            }
        }
        if let Some(job) = &mut self.job {
            if let Some(outcome) = job.poll() {
                let kind = self.job_kind.take();
                match (kind, &outcome) {
                    (Some(JobKind::Verify), Ok(report)) => {
                        self.verify_output = report.clone();
                        *status = "integrity check done".into();
                    }
                    (_, Ok(message)) => *status = message.clone(),
                    (_, Err(error)) => *status = format!("error: {error}"),
                }
                self.job = None;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(120));
            }
        }

        self.top_bar(ui, palette, paths, status);
        if let Some(error) = &self.open_error {
            ui.colored_label(theme::colors(palette).accent_high, error);
        }
        if self.center.is_none() {
            return;
        }
        theme::rule(ui, palette);

        ui.horizontal_wrapped(|ui| {
            for (view, label) in VIEWS {
                if ui.selectable_label(self.view == *view, *label).clicked() {
                    self.view = *view;
                    if *view == View::References {
                        self.ensure_refs();
                    }
                }
            }
        });
        theme::rule(ui, palette);

        let center = self.center.clone().unwrap();
        let refs = self.refs.clone();
        let mut intents = Intents::default();

        if matches!(
            self.view,
            View::Tree | View::Query | View::References
        ) {
            let selected = self.selected;
            let refs_detail = refs.clone();
            let center_detail = center.clone();
            egui::Panel::right("dc_detail")
                .resizable(true)
                .default_size(380.0)
                .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 8)))
                .show(ui, |ui| {
                    theme::eyebrow(ui, palette, "inspector");
                    egui::ScrollArea::vertical()
                        .auto_shrink([false; 2])
                        .show(ui, |ui| match selected {
                            Some(address) => {
                                let got = render_detail(
                                    ui,
                                    palette,
                                    &center_detail,
                                    address,
                                    refs_detail.as_deref(),
                                );
                                intents.merge(got);
                            }
                            None => {
                                ui.label(
                                    egui::RichText::new("select a node to inspect it")
                                        .color(theme::colors(palette).dim),
                                );
                            }
                        });
                });
        }

        egui::CentralPanel::default().show(ui, |ui| {
            let got = match self.view {
                View::Overview => {
                    self.view_overview(ui, palette, &center);
                    Intents::default()
                }
                View::Tree => self.view_tree(ui, palette, &center),
                View::Query => self.view_query(ui, palette, &center),
                View::References => self.view_references(ui, palette, &center),
                View::Names => {
                    self.view_names(ui, palette, &center);
                    Intents::default()
                }
                View::Keys => {
                    self.view_keys(ui, palette, &center);
                    Intents::default()
                }
                View::Verify => {
                    self.view_verify(ui, palette, status);
                    Intents::default()
                }
                View::Export => {
                    self.view_export(ui, palette, status);
                    Intents::default()
                }
                View::Import => {
                    self.view_import(ui, palette, paths, status);
                    Intents::default()
                }
                View::Edits => {
                    self.view_edits(ui, palette, status);
                    Intents::default()
                }
            };
            intents.merge(got);
        });

        if let Some(address) = intents.navigate {
            self.selected = Some(address);
            if matches!(self.view, View::Names | View::Keys | View::Overview) {
                self.view = View::Tree;
            }
        }
        if let Some(query) = intents.query {
            self.query = query;
            self.view = View::Query;
            self.run_query();
        }
        if let Some(name) = intents.asset_open {
            self.pending_asset = Some(name);
        }
    }

    fn top_bar(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        paths: &Paths,
        status: &mut String,
    ) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button("open a DataCenter…").clicked() {
                let start = paths.datacenter.clone();
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("datacenter", &["dat"])
                    .set_directory(start.parent().unwrap_or(std::path::Path::new(".")))
                    .pick_file()
                {
                    self.open(path, status);
                }
            }
            if self.center.is_none() && paths.datacenter.exists() && ui.button("open EUR").clicked()
            {
                self.open(paths.datacenter.clone(), status);
            }
            if let Some(center) = &self.center {
                theme::eyebrow(
                    ui,
                    palette,
                    format!(
                        "rev {} · {} sheets · {} nodes · key {}",
                        center.header.revision,
                        self.sheets.len(),
                        center.node_count(),
                        center
                            .keyiv
                            .map(|keyiv| keyiv.key_hex())
                            .unwrap_or_else(|| "?".into())
                    ),
                );
            }
            if let Some(job) = &self.job {
                ui.add(egui::Spinner::new());
                theme::eyebrow(ui, palette, job.label.clone());
            }
            if self.ref_job.is_some() {
                ui.add(egui::Spinner::new());
                theme::eyebrow(ui, palette, "building reference index…");
            }
        });
    }

    fn view_overview(&self, ui: &mut egui::Ui, palette: Palette, center: &DataCenter) {
        let colors = theme::colors(palette);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let row = |ui: &mut egui::Ui, label: &str, value: String| {
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [150.0, 16.0],
                            egui::Label::new(
                                egui::RichText::new(label).color(colors.dim).monospace(),
                            ),
                        );
                        ui.label(egui::RichText::new(value).color(colors.bone).monospace());
                    });
                };
                theme::eyebrow(ui, palette, "header");
                if let Some(path) = &self.file {
                    row(ui, "file", path.display().to_string());
                }
                if let Some(keyiv) = &center.keyiv {
                    row(ui, "key", keyiv.key_hex());
                    row(ui, "iv", keyiv.iv_hex());
                }
                row(ui, "version", center.header.version.to_string());
                row(ui, "revision", center.header.revision.to_string());
                row(ui, "timestamp", format!("{}", center.header.timestamp));
                row(ui, "inflated size", format!("{} bytes", center.raw_len()));
                theme::rule(ui, palette);
                theme::eyebrow(ui, palette, "structure");
                row(
                    ui,
                    "nodes",
                    format!(
                        "{} in {} segments",
                        center.node_count(),
                        center.node_segments.len()
                    ),
                );
                row(
                    ui,
                    "attributes",
                    format!(
                        "{} in {} segments",
                        center.attribute_count(),
                        center.attribute_segments.len()
                    ),
                );
                row(
                    ui,
                    "names",
                    format!(
                        "{} strings · {} data segments · {} entries",
                        center.names.addresses.len(),
                        center.names.data_segments.len(),
                        center.names.entries.len()
                    ),
                );
                row(
                    ui,
                    "values",
                    format!(
                        "{} strings · {} data segments · {} entries",
                        center.values.addresses.len(),
                        center.values.data_segments.len(),
                        center.values.entries.len()
                    ),
                );
                row(ui, "key definitions", center.keys.len().to_string());
                if let Some(index) = &self.refs {
                    row(
                        ui,
                        "indexed ids",
                        format!(
                            "{} · {} backlinks",
                            index.indexed_ids(),
                            index.backlink_count()
                        ),
                    );
                }
                theme::rule(ui, palette);
                theme::eyebrow(ui, palette, "largest sheets");
                let mut by_records = self.sheets.clone();
                by_records.sort_by(|a, b| b.2.cmp(&a.2));
                for (name, nodes, records) in by_records.iter().take(12) {
                    row(ui, name, format!("{records} records · {nodes} nodes"));
                }
            });
    }

    fn rebuild_tree(&mut self, center: &DataCenter) {
        self.tree_rows.clear();
        let Ok(root) = center.root() else {
            return;
        };
        let filter = self.sheet_filter.to_ascii_lowercase();
        for sheet in root.children() {
            if !filter.is_empty() {
                let keep = sheet
                    .name()
                    .map(|name| name.to_ascii_lowercase().contains(&filter))
                    .unwrap_or(false);
                if !keep {
                    continue;
                }
            }
            flatten_tree(center, &sheet, 0, &self.expanded, &mut self.tree_rows);
        }
    }

    fn view_tree(&mut self, ui: &mut egui::Ui, palette: Palette, center: &DataCenter) -> Intents {
        let mut intents = Intents::default();
        ui.horizontal(|ui| {
            theme::eyebrow(ui, palette, "node tree");
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.sheet_filter)
                    .hint_text("filter sheets")
                    .desired_width(180.0),
            );
            if response.changed() {
                self.tree_dirty = true;
            }
            if ui.button("collapse all").clicked() {
                self.expanded.clear();
                self.tree_dirty = true;
            }
            theme::eyebrow(ui, palette, format!("{} visible rows", self.tree_rows.len()));
        });
        theme::rule(ui, palette);
        if self.tree_dirty {
            self.rebuild_tree(center);
            self.tree_dirty = false;
        }
        let colors = theme::colors(palette);
        let selected = self.selected;
        let mut toggle: Option<Address> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show_rows(ui, 17.0, self.tree_rows.len(), |ui, range| {
                for index in range {
                    let row = &self.tree_rows[index];
                    if row.overflow {
                        ui.horizontal(|ui| {
                            ui.add_space(row.depth as f32 * 14.0 + 14.0);
                            theme::eyebrow(ui, palette, "… more, narrow with the filter or Query");
                        });
                        continue;
                    }
                    let Ok(node) = Node::new(center, row.address) else {
                        continue;
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(row.depth as f32 * 14.0);
                        if row.has_children {
                            let glyph = if self.expanded.contains(&row.address) {
                                "▾"
                            } else {
                                "▸"
                            };
                            if ui
                                .add(egui::Label::new(glyph).sense(egui::Sense::click()))
                                .clicked()
                            {
                                toggle = Some(row.address);
                            }
                        } else {
                            ui.add_space(14.0);
                        }
                        let color = if selected == Some(row.address) {
                            colors.accent_high
                        } else if row.has_children {
                            colors.bone
                        } else {
                            colors.dim
                        };
                        if ui
                            .add(
                                egui::Label::new(
                                    egui::RichText::new(describe_record(&node))
                                        .color(color)
                                        .monospace(),
                                )
                                .sense(egui::Sense::click()),
                            )
                            .clicked()
                        {
                            intents.navigate = Some(row.address);
                        }
                    });
                }
            });
        if let Some(address) = toggle {
            if self.expanded.contains(&address) {
                self.expanded.remove(&address);
            } else {
                self.expanded.insert(address);
            }
            self.tree_dirty = true;
        }
        intents
    }

    fn view_query(&mut self, ui: &mut egui::Ui, palette: Palette, center: &DataCenter) -> Intents {
        let mut intents = Intents::default();
        ui.horizontal(|ui| {
            let response = ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .hint_text("/ItemData/Item[@id=\"1\"]")
                    .desired_width(460.0),
            );
            if response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                self.run_query();
            }
            if ui.button("run").clicked() {
                self.run_query();
            }
            theme::eyebrow(
                ui,
                palette,
                format!("{} results · {:.1} ms", self.results.len(), self.query_ms),
            );
        });
        theme::rule(ui, palette);
        let selected = self.selected;
        let addresses = self.results.clone();
        egui::ScrollArea::vertical()
            .id_salt("dc_results")
            .auto_shrink([false; 2])
            .show_rows(ui, 18.0, addresses.len(), |ui, range| {
                for position in range {
                    let address = addresses[position];
                    let Ok(node) = Node::new(center, address) else {
                        continue;
                    };
                    let summary = summarize(&node);
                    if ui
                        .selectable_label(selected == Some(address), summary)
                        .clicked()
                    {
                        intents.navigate = Some(address);
                    }
                }
            });
        intents
    }

    fn view_references(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        center: &DataCenter,
    ) -> Intents {
        let mut intents = Intents::default();
        let Some(refs) = self.refs.clone() else {
            ui.label("building the reference index…");
            self.ensure_refs();
            return intents;
        };
        theme::eyebrow(
            ui,
            palette,
            format!(
                "resolve a record id across all {} sheets · {} ids indexed",
                self.sheets.len(),
                refs.indexed_ids()
            ),
        );
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.resolve_id)
                    .hint_text("record id, e.g. 1001")
                    .desired_width(180.0),
            );
            let _ = ui.button("resolve");
        });
        theme::rule(ui, palette);
        let Ok(id) = self.resolve_id.trim().parse::<i32>() else {
            ui.label(
                egui::RichText::new("enter a numeric id to list every record that declares it")
                    .color(theme::colors(palette).dim),
            );
            return intents;
        };
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                let targets = refs.records_with_id(id);
                theme::eyebrow(ui, palette, format!("{} record(s) with id {id}", targets.len()));
                for target in &targets {
                    if let Ok(node) = Node::new(center, target.address) {
                        let label = format!("{}  ·  {}", target.sheet, summarize(&node));
                        if ui.selectable_label(false, label).clicked() {
                            intents.navigate = Some(target.address);
                        }
                    }
                }
                theme::rule(ui, palette);
                let incoming = refs.incoming(id);
                theme::eyebrow(
                    ui,
                    palette,
                    format!("{} record(s) referencing id {id}", incoming.len()),
                );
                for backlink in incoming.iter().take(400) {
                    let source = Node::new(center, backlink.address)
                        .ok()
                        .map(|node| describe_record(&node))
                        .unwrap_or_else(|| refs.sheet_name(backlink.sheet).to_string());
                    let label = format!("{} . {}", source, refs.attr_name(backlink.attribute));
                    if ui.selectable_label(false, label).clicked() {
                        intents.navigate = Some(backlink.address);
                    }
                }
            });
        intents
    }

    fn view_names(&mut self, ui: &mut egui::Ui, palette: Palette, center: &DataCenter) {
        ui.horizontal(|ui| {
            theme::eyebrow(ui, palette, "name string table");
            ui.add(
                egui::TextEdit::singleline(&mut self.names_filter)
                    .hint_text("filter")
                    .desired_width(220.0),
            );
        });
        theme::rule(ui, palette);
        let colors = theme::colors(palette);
        let filter = self.names_filter.to_ascii_lowercase();
        let matches: Vec<(usize, &str)> = center
            .names_iter()
            .enumerate()
            .filter(|(_, name)| filter.is_empty() || name.to_ascii_lowercase().contains(&filter))
            .collect();
        theme::eyebrow(ui, palette, format!("{} name(s)", matches.len()));
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show_rows(ui, 16.0, matches.len(), |ui, range| {
                for index in range {
                    let (position, name) = matches[index];
                    ui.horizontal(|ui| {
                        ui.add_sized(
                            [56.0, 14.0],
                            egui::Label::new(
                                egui::RichText::new(format!("{}", position + 1))
                                    .color(colors.dim)
                                    .monospace(),
                            ),
                        );
                        ui.label(egui::RichText::new(name).color(colors.bone).monospace());
                    });
                }
            });
    }

    fn view_keys(&self, ui: &mut egui::Ui, palette: Palette, center: &DataCenter) {
        theme::eyebrow(ui, palette, format!("{} key definition(s)", center.keys.len()));
        theme::rule(ui, palette);
        let colors = theme::colors(palette);
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                egui::Grid::new("dc_keys")
                    .num_columns(2)
                    .striped(true)
                    .show(ui, |ui| {
                        for (index, key) in center.keys.iter().enumerate() {
                            ui.label(
                                egui::RichText::new(format!("{index:>3}"))
                                    .color(colors.dim)
                                    .monospace(),
                            );
                            let names: Vec<&str> = key
                                .name_indexes
                                .iter()
                                .map(|value| match value {
                                    0 => "-",
                                    index => center.name(*index).unwrap_or("?"),
                                })
                                .collect();
                            ui.label(
                                egui::RichText::new(names.join(", "))
                                    .color(colors.bone)
                                    .monospace(),
                            );
                            ui.end_row();
                        }
                    });
            });
    }

    fn view_verify(&mut self, ui: &mut egui::Ui, palette: Palette, status: &mut String) {
        theme::eyebrow(
            ui,
            palette,
            "repack the loaded data in memory and compare it to the original",
        );
        ui.add_space(4.0);
        let can_run = self.job.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new("run integrity check"))
            .clicked()
        {
            self.start_verify(status);
        }
        theme::rule(ui, palette);
        if self.verify_output.is_empty() {
            ui.label(
                egui::RichText::new("no report yet").color(theme::colors(palette).dim),
            );
            return;
        }
        egui::ScrollArea::vertical()
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&self.verify_output)
                            .monospace()
                            .color(theme::colors(palette).bone),
                    )
                    .wrap(),
                );
            });
    }

    fn view_export(&mut self, ui: &mut egui::Ui, palette: Palette, status: &mut String) {
        theme::eyebrow(ui, palette, "export decoded records to disk");
        ui.horizontal(|ui| {
            ui.label("format");
            ui.selectable_value(&mut self.export_format, ExportFormat::Xml, "XML");
            ui.selectable_value(&mut self.export_format, ExportFormat::Json, "JSON");
        });
        ui.horizontal(|ui| {
            ui.label("scope");
            ui.selectable_value(&mut self.export_scope, ExportScope::WholeFile, "whole file");
            ui.selectable_value(&mut self.export_scope, ExportScope::Sheet, "one sheet");
            ui.selectable_value(&mut self.export_scope, ExportScope::Query, "current query");
        });
        if self.export_scope == ExportScope::Sheet {
            ui.horizontal(|ui| {
                ui.label("sheet");
                egui::ComboBox::from_id_salt("dc_export_sheet")
                    .selected_text(if self.export_sheet.is_empty() {
                        "pick…".to_string()
                    } else {
                        self.export_sheet.clone()
                    })
                    .width(260.0)
                    .show_ui(ui, |ui| {
                        for (name, _, _) in &self.sheets {
                            ui.selectable_value(&mut self.export_sheet, name.clone(), name);
                        }
                    });
            });
        }
        if self.export_scope != ExportScope::Query {
            ui.checkbox(&mut self.export_merge, "one file per sheet group (merge)");
        } else {
            theme::eyebrow(ui, palette, format!("query: {}", self.query));
        }
        theme::rule(ui, palette);
        let can_run = self.job.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new("choose a folder and export…"))
            .clicked()
        {
            if let Some(directory) = rfd::FileDialog::new().pick_folder() {
                self.start_export(directory, status);
            }
        }
    }

    fn view_import(
        &mut self,
        ui: &mut egui::Ui,
        palette: Palette,
        paths: &Paths,
        status: &mut String,
    ) {
        theme::eyebrow(
            ui,
            palette,
            "pack a folder of exported XML back into an encrypted .dat",
        );
        ui.horizontal(|ui| {
            ui.label("template");
            let label = self
                .import_template
                .as_ref()
                .or(self.file.as_ref())
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| "none".into());
            theme::eyebrow(ui, palette, label);
            if ui.button("pick…").clicked() {
                if let Some(path) = rfd::FileDialog::new()
                    .add_filter("datacenter", &["dat"])
                    .pick_file()
                {
                    self.import_template = Some(path);
                }
            }
            if ui.button("use loaded").clicked() {
                self.import_template = self.file.clone();
            }
        });
        theme::eyebrow(
            ui,
            palette,
            "the template supplies attribute types, keys, name order and the encryption key",
        );
        theme::rule(ui, palette);
        let can_run = self.job.is_none();
        if ui
            .add_enabled(can_run, egui::Button::new("choose an XML folder to pack…"))
            .clicked()
        {
            if let Some(directory) = rfd::FileDialog::new().pick_folder() {
                let default_name = paths.datacenter.clone();
                if let Some(target) = rfd::FileDialog::new()
                    .set_file_name(
                        default_name
                            .file_name()
                            .and_then(|name| name.to_str())
                            .unwrap_or("DataCenter_Final_EUR.dat"),
                    )
                    .save_file()
                {
                    self.start_import(directory, target, status);
                }
            }
        }
    }

    fn view_edits(&mut self, ui: &mut egui::Ui, palette: Palette, status: &mut String) {
        theme::eyebrow(
            ui,
            palette,
            "queued edits apply to the nodes matched by their selector",
        );
        let select = self.query.clone();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.edit_attribute)
                    .hint_text("attribute / child name")
                    .desired_width(180.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.edit_value)
                    .hint_text("value")
                    .desired_width(220.0),
            );
        });
        theme::eyebrow(ui, palette, format!("selector: {select}"));
        ui.horizontal_wrapped(|ui| {
            if ui.button("set").clicked() && !self.edit_attribute.is_empty() {
                self.edits.push(Edit {
                    select: select.clone(),
                    op: Op::Set {
                        attribute: self.edit_attribute.clone(),
                        value: self.edit_value.clone(),
                    },
                });
            }
            if ui.button("remove attribute").clicked() && !self.edit_attribute.is_empty() {
                self.edits.push(Edit {
                    select: select.clone(),
                    op: Op::RemoveAttribute {
                        attribute: self.edit_attribute.clone(),
                    },
                });
            }
            if ui.button("add child").clicked() && !self.edit_attribute.is_empty() {
                self.edits.push(Edit {
                    select: select.clone(),
                    op: Op::InsertChild {
                        name: self.edit_attribute.clone(),
                    },
                });
            }
            if ui.button("clone node").clicked() {
                self.edits.push(Edit {
                    select: select.clone(),
                    op: Op::Clone,
                });
            }
            if ui.button("delete node").clicked() {
                self.edits.push(Edit {
                    select,
                    op: Op::RemoveNode,
                });
            }
            if !self.edits.is_empty() && ui.button("clear queue").clicked() {
                self.edits.clear();
            }
        });
        theme::rule(ui, palette);
        egui::ScrollArea::vertical()
            .max_height(220.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for edit in &self.edits {
                    theme::eyebrow(
                        ui,
                        palette,
                        format!("{}  ·  {}", edit.select, edit.op.describe()),
                    );
                }
            });
        theme::rule(ui, palette);
        let can_save = !self.edits.is_empty() && self.job.is_none();
        if ui
            .add_enabled(can_save, egui::Button::new("save a patched .dat…"))
            .clicked()
        {
            if let Some(target) = rfd::FileDialog::new()
                .set_file_name("DataCenter_Final_EUR.dat")
                .save_file()
            {
                self.start_save(target, status);
            }
        }
    }

    fn start_verify(&mut self, status: &mut String) {
        let Some(file) = self.file.clone() else {
            return;
        };
        *status = "verifying…".into();
        self.job_kind = Some(JobKind::Verify);
        self.job = Some(Job::spawn("verify", move |_| {
            let dc = DataCenter::open(&file).map_err(|error| error.to_string())?;
            let builder =
                tera_datacenter::Builder::from_datacenter(&dc).map_err(|error| error.to_string())?;
            let image = builder.pack().map_err(|error| error.to_string())?;
            let rebuilt =
                DataCenter::from_inflated(image).map_err(|error| error.to_string())?;
            let before = sheet_summary(&dc).map_err(|error| error.to_string())?;
            let after = sheet_summary(&rebuilt).map_err(|error| error.to_string())?;
            let mut report = String::new();
            report.push_str(&format!(
                "nodes      {:>9} -> {}\n",
                dc.node_count(),
                rebuilt.node_count()
            ));
            report.push_str(&format!(
                "attributes {:>9} -> {}\n",
                dc.attribute_count(),
                rebuilt.attribute_count()
            ));
            report.push_str(&format!(
                "names      {:>9} -> {}\n",
                dc.names.addresses.len(),
                rebuilt.names.addresses.len()
            ));
            report.push_str(&format!(
                "values     {:>9} -> {}\n",
                dc.values.addresses.len(),
                rebuilt.values.addresses.len()
            ));
            let mut mismatches = 0usize;
            for (name, count) in &before {
                match after.get(name) {
                    Some(other) if other == count => {}
                    Some(other) => {
                        report.push_str(&format!("sheet {name}: {count} -> {other}\n"));
                        mismatches += 1;
                    }
                    None => {
                        report.push_str(&format!("sheet {name}: missing after repack\n"));
                        mismatches += 1;
                    }
                }
            }
            if mismatches == 0 && before.len() == after.len() {
                report.push_str(&format!("\nall {} sheets match", before.len()));
            } else {
                report.push_str(&format!("\n{mismatches} sheet mismatch(es)"));
            }
            Ok(report)
        }));
    }

    fn start_export(&mut self, directory: PathBuf, status: &mut String) {
        let Some(center) = self.center.clone() else {
            return;
        };
        let format = self.export_format;
        let scope = self.export_scope;
        let sheet = self.export_sheet.clone();
        let query = self.query.clone();
        let merge = self.export_merge;
        *status = "exporting…".into();
        self.job_kind = Some(JobKind::Export);
        self.job = Some(Job::spawn("export", move |_| {
            std::fs::create_dir_all(&directory).map_err(|error| error.to_string())?;
            let extension = match format {
                ExportFormat::Json => "json",
                ExportFormat::Xml => "xml",
            };
            let root = center.root().map_err(|error| error.to_string())?;
            let write_one = |node: &Node, path: &std::path::Path| -> Result<(), String> {
                let file = std::fs::File::create(path).map_err(|error| error.to_string())?;
                let mut out = std::io::BufWriter::new(file);
                match format {
                    ExportFormat::Json => tera_datacenter::export::write_json(&mut out, node, true),
                    ExportFormat::Xml => tera_datacenter::export::write_xml(&mut out, node, true),
                }
                .map_err(|error| error.to_string())
            };
            let mut written = 0usize;
            match scope {
                ExportScope::Query => {
                    let nodes =
                        tera_datacenter::query(root, &query).map_err(|error| error.to_string())?;
                    for (position, node) in nodes.iter().enumerate() {
                        let name = node.name().unwrap_or("node");
                        let path =
                            directory.join(format!("{name}-{:05}.{extension}", position + 1));
                        write_one(node, &path)?;
                        written += 1;
                    }
                }
                _ => {
                    let mut groups: std::collections::BTreeMap<String, Vec<Node>> =
                        std::collections::BTreeMap::new();
                    for child in root.children() {
                        let name = child.name().unwrap_or("node").to_string();
                        if scope == ExportScope::Sheet && name != sheet {
                            continue;
                        }
                        groups.entry(name).or_default().push(child);
                    }
                    for (name, nodes) in &groups {
                        if merge {
                            let path = directory.join(format!("{name}.{extension}"));
                            let file =
                                std::fs::File::create(&path).map_err(|error| error.to_string())?;
                            let mut out = std::io::BufWriter::new(file);
                            write_group(&mut out, name, nodes, format)
                                .map_err(|error| error.to_string())?;
                            written += 1;
                        } else {
                            let sub = directory.join(name);
                            std::fs::create_dir_all(&sub).map_err(|error| error.to_string())?;
                            for (position, node) in nodes.iter().enumerate() {
                                let path =
                                    sub.join(format!("{name}-{:05}.{extension}", position + 1));
                                write_one(node, &path)?;
                                written += 1;
                            }
                        }
                    }
                }
            }
            Ok(format!(
                "{written} file(s) written to {}",
                directory.display()
            ))
        }));
    }

    fn start_import(&mut self, directory: PathBuf, target: PathBuf, status: &mut String) {
        let template_path = self.import_template.clone().or_else(|| self.file.clone());
        *status = "packing…".into();
        self.job_kind = Some(JobKind::Import);
        self.job = Some(Job::spawn("pack", move |_| {
            let template_dc = match &template_path {
                Some(path) => Some(DataCenter::open(path).map_err(|error| error.to_string())?),
                None => None,
            };
            let template = match &template_dc {
                Some(dc) => Some(
                    tera_datacenter::Template::from_datacenter(dc)
                        .map_err(|error| error.to_string())?,
                ),
                None => None,
            };
            let mut importer = tera_datacenter::Importer::new(template.as_ref());
            let mut files = Vec::new();
            collect_xml(&directory, &mut files).map_err(|error| error.to_string())?;
            files.sort();
            if files.is_empty() {
                return Err(format!("no .xml files under {}", directory.display()));
            }
            for file in &files {
                importer
                    .read_file(file)
                    .map_err(|error| format!("{}: {error}", file.display()))?;
            }
            let image = importer.builder.pack().map_err(|error| error.to_string())?;
            let keyiv = template_dc.as_ref().and_then(|dc| dc.keyiv);
            let bytes = match keyiv {
                Some(keyiv) => {
                    tera_datacenter::wrap(&image, &keyiv, 6).map_err(|error| error.to_string())?
                }
                None => image,
            };
            std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
            Ok(format!(
                "packed {} file(s) · {} bytes written to {}",
                files.len(),
                bytes.len(),
                target.display()
            ))
        }));
    }

    fn start_save(&mut self, target: PathBuf, status: &mut String) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let edits = self.edits.clone();
        *status = "rebuilding the DataCenter…".into();
        self.job_kind = Some(JobKind::Save);
        self.job = Some(Job::spawn("repack", move |_| {
            let center = DataCenter::open(&file).map_err(|error| error.to_string())?;
            let keyiv = center.keyiv;
            let mut builder = tera_datacenter::Builder::from_datacenter(&center)
                .map_err(|error| error.to_string())?;
            let mut touched = 0usize;
            for edit in &edits {
                let targets = tera_datacenter::query_builder(&builder, &edit.select)
                    .map_err(|error| error.to_string())?;
                for id in targets {
                    match &edit.op {
                        Op::Set { attribute, value } => {
                            builder
                                .set_attribute(id, attribute, value)
                                .map_err(|error| error.to_string())?;
                        }
                        Op::RemoveAttribute { attribute } => {
                            builder.remove_attribute(id, attribute);
                        }
                        Op::InsertChild { name } => {
                            builder.insert(id, name);
                        }
                        Op::Clone => {
                            let copy = builder.duplicate(id);
                            if let Some(parent) = builder.parent_of(id) {
                                builder.attach(parent, copy);
                                builder.adopt_key(parent, copy);
                            }
                        }
                        Op::RemoveNode => {
                            builder.remove(id);
                        }
                    }
                    touched += 1;
                }
            }
            let image = builder.pack().map_err(|error| error.to_string())?;
            let bytes = match keyiv {
                Some(keyiv) => {
                    tera_datacenter::wrap(&image, &keyiv, 6).map_err(|error| error.to_string())?
                }
                None => image,
            };
            std::fs::write(&target, &bytes).map_err(|error| error.to_string())?;
            Ok(format!(
                "{touched} node(s) edited · {} bytes written to {}",
                bytes.len(),
                target.display()
            ))
        }));
    }
}

const NAME_HINTS: &[&str] = &[
    "name", "title", "string", "label", "desc", "text", "key", "tooltip",
];

fn readable_name(node: &Node<'_>) -> Option<String> {
    let mut fallback: Option<String> = None;
    for attribute in node.attributes() {
        let (Ok(attr), Ok(Value::Str(text))) = (attribute.name(), attribute.value()) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let lowered = attr.to_ascii_lowercase();
        if NAME_HINTS.iter().any(|hint| lowered.contains(hint)) {
            return Some(text.to_string());
        }
        fallback.get_or_insert_with(|| text.to_string());
    }
    fallback
}

fn describe_record(node: &Node<'_>) -> String {
    let name = node.name().unwrap_or("?");
    let mut label = String::from(name);
    if let Some(id) = node.get("id").and_then(|value| value.as_i32()) {
        label.push_str(&format!(" #{id}"));
    }
    if let Some(readable) = readable_name(node) {
        let trimmed: String = readable.chars().take(48).collect();
        label.push_str(&format!("  “{trimmed}”"));
    } else if node.child_count() > 0 {
        label.push_str(&format!("  ({})", node.child_count()));
    }
    label
}

fn summarize(node: &Node<'_>) -> String {
    let mut summary = describe_record(node);
    let mut shown = 0;
    for attribute in node.attributes() {
        if shown >= 3 {
            break;
        }
        let (Ok(attr), Ok(value)) = (attribute.name(), attribute.value()) else {
            continue;
        };
        if attr.eq_ignore_ascii_case("id") {
            continue;
        }
        summary.push_str(&format!("  {attr}={}", value.to_text()));
        shown += 1;
    }
    summary
}

fn type_badge(value: &Value<'_>) -> (&'static str, egui::Color32) {
    match value {
        Value::Int(_) => ("int", egui::Color32::from_rgb(0x7f, 0xb0, 0xe0)),
        Value::Float(_) => ("flt", egui::Color32::from_rgb(0x9c, 0xd3, 0x8a)),
        Value::Bool(_) => ("bool", egui::Color32::from_rgb(0xd0, 0x9a, 0xe0)),
        Value::Str(_) => ("str", egui::Color32::from_rgb(0xe7, 0xa9, 0x58)),
    }
}

fn render_detail(
    ui: &mut egui::Ui,
    palette: Palette,
    center: &DataCenter,
    address: Address,
    refs: Option<&RefIndex>,
) -> Intents {
    let mut intents = Intents::default();
    let Ok(node) = Node::new(center, address) else {
        ui.label("node is no longer reachable");
        return intents;
    };
    let colors = theme::colors(palette);
    ui.horizontal(|ui| {
        ui.label(theme::display(palette, node.name().unwrap_or("?"), 16.0));
        theme::eyebrow(ui, palette, format!("@ {address}"));
    });
    if let Some(key) = node.key_definition() {
        let names: Vec<&str> = key
            .name_indexes
            .iter()
            .filter(|value| **value != 0)
            .map(|value| center.name(*value).unwrap_or("?"))
            .collect();
        if !names.is_empty() {
            theme::eyebrow(ui, palette, format!("key: {}", names.join(", ")));
        }
    }
    theme::rule(ui, palette);
    theme::eyebrow(ui, palette, "attributes");
    egui::Grid::new("dc_detail_attrs")
        .num_columns(3)
        .striped(true)
        .show(ui, |ui| {
            for attribute in node.attributes() {
                let (Ok(name), Ok(value)) = (attribute.name(), attribute.value()) else {
                    continue;
                };
                let (badge, color) = type_badge(&value);
                ui.label(egui::RichText::new(badge).color(color).monospace().size(10.0));
                ui.label(egui::RichText::new(name).color(colors.dim).monospace());
                ui.label(
                    egui::RichText::new(value.to_text().to_string())
                        .color(colors.bone)
                        .monospace(),
                );
                ui.end_row();
            }
        });

    let assets = tera_datacenter::asset_references(&node);
    if !assets.is_empty() {
        theme::rule(ui, palette);
        theme::eyebrow(ui, palette, "linked assets");
        for (name, value) in &assets {
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(format!("{name} =")).color(colors.dim));
                if ui.small_button(format!("→ {value}")).clicked() {
                    intents.asset_open = Some(value.clone());
                }
            });
        }
    }

    if let Some(refs) = refs {
        theme::rule(ui, palette);
        theme::eyebrow(ui, palette, "outbound references");
        let outbound = refs.outbound(&node);
        if outbound.is_empty() {
            ui.label(egui::RichText::new("none").color(colors.dim));
        }
        for reference in &outbound {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    egui::RichText::new(format!("{} = {}", reference.attribute, reference.value))
                        .color(colors.dim)
                        .monospace(),
                );
                for target in &reference.targets {
                    let detail = Node::new(center, target.address)
                        .ok()
                        .and_then(|node| readable_name(&node));
                    let label = match detail {
                        Some(text) => format!("→ {} “{}”", target.sheet, text),
                        None => format!("→ {}", target.sheet),
                    };
                    if ui.small_button(label).clicked() {
                        intents.navigate = Some(target.address);
                    }
                }
                if reference.ambiguous && reference.total > 0 {
                    theme::eyebrow(ui, palette, format!("{} candidates", reference.total));
                }
            });
        }
        if let Some(id) = node.get("id").and_then(|value| value.as_i32()) {
            let incoming = refs.incoming(id);
            theme::rule(ui, palette);
            theme::eyebrow(
                ui,
                palette,
                format!("{} inbound reference(s) to id {id}", incoming.len()),
            );
            for backlink in incoming.iter().take(80) {
                let source = Node::new(center, backlink.address)
                    .ok()
                    .map(|node| describe_record(&node))
                    .unwrap_or_else(|| refs.sheet_name(backlink.sheet).to_string());
                let label = format!("← {} . {}", source, refs.attr_name(backlink.attribute));
                if ui.selectable_label(false, label).clicked() {
                    intents.navigate = Some(backlink.address);
                }
            }
        }
    }
    intents
}

fn flatten_tree(
    center: &DataCenter,
    node: &Node<'_>,
    depth: usize,
    expanded: &HashSet<Address>,
    out: &mut Vec<TreeRow>,
) {
    let address = node.address();
    let has_children = node.child_count() > 0;
    out.push(TreeRow {
        address,
        depth,
        has_children,
        overflow: false,
    });
    if has_children && expanded.contains(&address) {
        let mut shown = 0usize;
        for child in node.children() {
            if shown >= 2000 {
                out.push(TreeRow {
                    address: Address::NONE,
                    depth: depth + 1,
                    has_children: false,
                    overflow: true,
                });
                break;
            }
            flatten_tree(center, &child, depth + 1, expanded, out);
            shown += 1;
        }
    }
}

fn write_group<W: std::io::Write>(
    out: &mut W,
    name: &str,
    nodes: &[Node<'_>],
    format: ExportFormat,
) -> tera_datacenter::Result<()> {
    match format {
        ExportFormat::Json => {
            out.write_all(b"[")?;
            for (index, node) in nodes.iter().enumerate() {
                if index > 0 {
                    out.write_all(b",")?;
                }
                tera_datacenter::export::write_json(out, node, true)?;
            }
            out.write_all(b"]\n")?;
        }
        ExportFormat::Xml => {
            out.write_all(b"<?xml version=\"1.0\" encoding=\"utf-8\"?>\n")?;
            out.write_all(format!("<Collection name=\"{name}\">\n").as_bytes())?;
            for node in nodes {
                tera_datacenter::export::write_xml(out, node, false)?;
            }
            out.write_all(b"</Collection>\n")?;
        }
    }
    Ok(())
}

fn collect_xml(directory: &std::path::Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_dir() {
            collect_xml(&path, out)?;
        } else if path.extension().map(|ext| ext == "xml").unwrap_or(false) {
            out.push(path);
        }
    }
    Ok(())
}

fn sheet_summary(dc: &DataCenter) -> tera_datacenter::Result<std::collections::BTreeMap<String, u64>> {
    let mut counts: std::collections::BTreeMap<String, u64> = std::collections::BTreeMap::new();
    for child in dc.root()?.children() {
        *counts.entry(child.name()?.to_string()).or_insert(0) += u64::from(child.child_count());
    }
    Ok(counts)
}
