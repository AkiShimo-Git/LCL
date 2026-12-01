use std::{collections::HashMap, sync::Arc};

use anyhow::bail;
use futures_util::future::join_all;

use super::*;
use crate::{
    instance_files::{RESOURCE_TRASH, resolve_directory},
    remote_jar::RemoteJar,
    resources::{self, Release, ReleaseDependency, ResourceFile, ResourceKind},
};

const MAX_REPLACEMENTS: usize = 8;
const MAX_CANDIDATES: usize = 64;
const MAX_REMOTE_READS: usize = 96;
const MAX_SEARCH_STATES: usize = 1_024;
const CANDIDATE_BATCH: usize = 3;

#[derive(Clone)]
pub(crate) struct RepairPlan(Arc<PreparedRepair>);

impl PartialEq for RepairPlan {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

pub(crate) struct ModChange {
    pub(crate) id: String,
    pub(crate) old_version: String,
    pub(crate) new_version: String,
}

impl RepairPlan {
    pub(crate) fn changes(&self) -> &[ModChange] {
        &self.0.changes
    }

    pub(crate) fn findings(&self) -> &[String] {
        &self.0.findings
    }

    pub(crate) async fn still_current(&self, game_dir: &Path, instance: &Instance) -> bool {
        if &self.0.instance != instance {
            return false;
        }
        let plan = Arc::clone(&self.0);
        let game_dir = game_dir.to_owned();
        tokio::task::spawn_blocking(move || {
            fs::canonicalize(game_dir).is_ok_and(|game| game == plan.game)
                && verify_installation(&plan).is_ok()
        })
        .await
        .unwrap_or(false)
    }
}

struct PreparedRepair {
    instance: Instance,
    game: PathBuf,
    mods: PathBuf,
    installed: Vec<InstalledMod>,
    selected: Selection,
    changes: Vec<ModChange>,
    findings: Vec<String>,
}

struct Candidate {
    release_id: String,
    project_id: Option<String>,
    dependencies: Vec<ReleaseDependency>,
    file: ResourceFile,
    descriptors: Vec<FabricMod>,
}

struct CandidateProbe {
    descriptor: FabricMod,
    jar: RemoteJar,
}

type Selection = BTreeMap<usize, Arc<Candidate>>;
type Targets<'a> = BTreeMap<usize, Vec<&'a ModRepair>>;

struct Search<'a, F> {
    cache: &'a Path,
    instance: &'a Instance,
    installed: &'a [InstalledMod],
    releases: HashMap<usize, Result<Arc<[Release]>, String>>,
    probes: HashMap<String, Result<Arc<CandidateProbe>, String>>,
    descriptors: HashMap<String, Result<Arc<Candidate>, String>>,
    remote_reads: usize,
    states: usize,
    max_replacements: usize,
    depth_limited: bool,
    progress: F,
}

pub(crate) async fn plan(
    cache: &Path,
    game_dir: &Path,
    instance: &Instance,
    primary: &[ModRepair],
    alternative: &[ModRepair],
    progress: impl FnMut(&str),
) -> Result<RepairPlan> {
    ensure!(
        instance.loader == LoaderKind::Fabric,
        "目前支持修复 Fabric 模组"
    );
    let game_dir = game_dir.to_owned();
    let (game, mods, installed) = tokio::task::spawn_blocking(move || {
        let game = fs::canonicalize(game_dir).context("找不到实例的游戏目录")?;
        let mods = resolve_directory(&game, Path::new("mods"), false)?
            .context("找不到实例的 mods 目录")?;
        let installed = scan_installed(&mods)?;
        Ok::<_, anyhow::Error>((game, mods, installed))
    })
    .await??;
    let mut search = Search {
        cache,
        instance,
        installed: &installed,
        releases: HashMap::new(),
        probes: HashMap::new(),
        descriptors: HashMap::new(),
        remote_reads: 0,
        states: 0,
        max_replacements: 0,
        depth_limited: false,
        progress,
    };
    let mut errors = Vec::new();
    for repairs in [primary, alternative]
        .into_iter()
        .filter(|set| !set.is_empty())
    {
        let summary = repairs
            .iter()
            .map(|repair| repair.id.as_str())
            .collect::<Vec<_>>()
            .join("、");
        let selected = match search.solve(repairs).await {
            Ok(selected) => selected,
            Err(error) => {
                errors.push(format!("替换 {summary}：{error:#}"));
                continue;
            }
        };
        let changes = selected
            .iter()
            .map(|(&index, candidate)| {
                let old = &installed[index].descriptors[0];
                ModChange {
                    id: old.id.clone(),
                    old_version: old.version.clone(),
                    new_version: candidate.descriptors[0].version.clone(),
                }
            })
            .collect();
        let findings = findings(instance, &installed, &selected);
        return Ok(RepairPlan(Arc::new(PreparedRepair {
            instance: instance.clone(),
            game,
            mods,
            installed,
            selected,
            changes,
            findings,
        })));
    }
    ensure!(!errors.is_empty(), "启动日志未提供可修复的模组");
    bail!("未找到兼容的模组组合。\n{}", errors.join("\n"));
}

impl<F: FnMut(&str)> Search<'_, F> {
    async fn solve(&mut self, repairs: &[ModRepair]) -> Result<Selection> {
        let mut targets = Targets::new();
        for repair in repairs {
            ensure!(
                valid_id(&repair.id) && !builtin(&repair.id),
                "模组 ID 无效：{}",
                repair.id
            );
            let index = installed_provider(self.installed, &repair.id)?
                .with_context(|| format!("找不到已启用的 {} 模组", repair.id))?;
            targets.entry(index).or_default().push(repair);
        }
        ensure!(targets.len() <= MAX_REPLACEMENTS, "涉及替换的模组过多");
        self.states = 0;
        self.remote_reads = 0;
        for limit in targets.len()..=MAX_REPLACEMENTS {
            self.max_replacements = limit;
            self.depth_limited = false;
            let mut selected = Selection::new();
            match self.search(&mut targets, &mut selected).await {
                Ok(()) => return Ok(selected),
                Err(error) if !self.depth_limited || limit == MAX_REPLACEMENTS => {
                    return Err(error);
                }
                Err(_) => {}
            }
        }
        bail!("未找到兼容的模组组合")
    }

    async fn search(&mut self, targets: &mut Targets<'_>, selected: &mut Selection) -> Result<()> {
        self.states += 1;
        ensure!(self.states <= MAX_SEARCH_STATES, "已达到兼容组合搜索上限");
        if let Some((&index, constraints)) = targets
            .iter()
            .find(|(index, _)| !selected.contains_key(index))
        {
            let constraints = constraints.clone();
            let old = &self.installed[index].descriptors[0];
            let id = old.id.clone();
            let old_hash = &self.installed[index].sha1;
            let releases = self.releases(index).await?;
            let mut first_conflict = None;
            let mut first_read_error = None;
            let mut candidates = releases
                .iter()
                .filter_map(|release| Some((release, release_file(release)?)))
                .filter(|(_, file)| !file.sha1().eq_ignore_ascii_case(old_hash))
                .collect::<Vec<_>>();
            candidates.sort_by_cached_key(|(release, _)| {
                candidate_rank(release, self.instance, &id, &constraints, selected)
            });
            candidates.sort_by_cached_key(|(_, file)| {
                self.probes
                    .get(file.sha1())
                    .and_then(|result| result.as_ref().ok())
                    .is_some_and(|probe| {
                        self.fixed_conflict(targets, selected, index, &probe.descriptor, true)
                            .is_some()
                    })
            });
            let checked = candidates.len().min(MAX_CANDIDATES);
            for batch in candidates[..checked].chunks(CANDIDATE_BATCH) {
                self.prefetch(&id, batch).await;
                for &(release, file) in batch {
                    let candidate = match self
                        .candidate(targets, selected, index, release, file)
                        .await
                    {
                        Ok(Some(candidate)) => candidate,
                        Ok(None) => continue,
                        Err(error) if error.downcast_ref::<TopLevelConflict>().is_some() => {
                            first_conflict.get_or_insert_with(|| format!("{error:#}"));
                            continue;
                        }
                        Err(error) => {
                            first_read_error.get_or_insert_with(|| format!("{error:#}"));
                            continue;
                        }
                    };
                    if !constraints
                        .iter()
                        .all(|repair| satisfies(repair, &candidate.descriptors))
                        || !destination_available(
                            self.installed,
                            index,
                            selected,
                            &candidate.file.filename,
                        )?
                    {
                        continue;
                    }
                    selected.insert(index, candidate);
                    match Box::pin(self.search(targets, selected)).await {
                        Ok(()) => return Ok(()),
                        Err(error) => {
                            first_conflict.get_or_insert_with(|| format!("{error:#}"));
                        }
                    }
                    selected.remove(&index);
                }
            }
            let requirements = constraints
                .iter()
                .flat_map(|repair| &repair.requirements)
                .map(|requirement| {
                    if requirement.excluded {
                        format!("排除 {}", requirement.range)
                    } else {
                        requirement.range.clone()
                    }
                })
                .collect::<Vec<_>>()
                .join("、");
            let reason = match (first_conflict, first_read_error) {
                (Some(conflict), _) => conflict,
                (None, Some(error)) => format!("无法核对部分候选的依赖：{error}"),
                (None, None) if checked == MAX_CANDIDATES => "已达到候选版本检查上限".to_owned(),
                (None, None) if requirements.is_empty() => "没有可替换的同游戏版本".to_owned(),
                (None, None) => format!("没有满足版本条件的候选：{requirements}"),
            };
            bail!("{id}：{reason}");
        }

        let Some(conflict) = incompatible(self.instance, self.installed, selected) else {
            return Ok(());
        };
        let detail = conflict.detail();
        let provider = installed_provider(self.installed, conflict.target)?;
        let indexes = [Some(conflict.owner_index), provider]
            .into_iter()
            .flatten()
            .filter(|index| !selected.contains_key(index))
            .collect::<BTreeSet<_>>();
        if !indexes.is_empty() && targets.len() >= self.max_replacements {
            self.depth_limited = true;
        } else {
            let mut first_error = None;
            for index in indexes {
                targets.insert(index, Vec::new());
                match Box::pin(self.search(targets, selected)).await {
                    Ok(()) => return Ok(()),
                    Err(error) => first_error.get_or_insert_with(|| format!("{error:#}")),
                };
                targets.remove(&index);
            }
            if let Some(error) = first_error {
                bail!("{detail}。{error}");
            }
        }
        bail!("{detail}");
    }

    async fn releases(&mut self, index: usize) -> Result<Arc<[Release]>> {
        if let Some(result) = self.releases.get(&index) {
            return result.clone().map_err(anyhow::Error::msg);
        }
        let installed = &self.installed[index];
        let id = &installed.descriptors[0].id;
        (self.progress)(&format!("正在查询 {id} 的可用版本…"));
        let result = async {
            let release = resources::installed_mod_release(self.cache, &installed.sha1).await?;
            let project = release.project_id.context("Modrinth 版本缺少项目 ID")?;
            let releases = resources::compatible_mod_releases(
                self.cache,
                &project,
                &self.instance.game_version,
                "fabric",
            )
            .await?;
            Ok::<_, anyhow::Error>(Arc::from(releases))
        }
        .await
        .map_err(|error| format!("{error:#}"));
        self.releases.insert(index, result.clone());
        result.map_err(anyhow::Error::msg)
    }

    async fn prefetch(&mut self, id: &str, batch: &[(&Release, &ResourceFile)]) {
        let mut requested = BTreeSet::new();
        let missing = batch
            .iter()
            .copied()
            .filter(|(_, file)| {
                !self.descriptors.contains_key(file.sha1())
                    && !self.probes.contains_key(file.sha1())
                    && requested.insert(file.sha1())
            })
            .take(MAX_REMOTE_READS.saturating_sub(self.remote_reads))
            .collect::<Vec<_>>();
        if missing.is_empty() {
            return;
        }
        self.remote_reads += missing.len();
        (self.progress)(&format!("正在核对 {id} 的候选版本依赖…"));
        let results = join_all(missing.iter().map(|(_, file)| probe_candidate(file))).await;
        for ((_, file), result) in missing.into_iter().zip(results) {
            self.probes.insert(
                file.sha1().to_owned(),
                result.map(Arc::new).map_err(|error| format!("{error:#}")),
            );
        }
    }

    async fn candidate(
        &mut self,
        targets: &Targets<'_>,
        selected: &Selection,
        index: usize,
        release: &Release,
        file: &ResourceFile,
    ) -> Result<Option<Arc<Candidate>>> {
        let id = &self.installed[index].descriptors[0].id;
        if !self.descriptors.contains_key(file.sha1()) {
            let probe = self
                .probes
                .get(file.sha1())
                .context("已达到远程模组元数据读取上限")?
                .clone()
                .map_err(anyhow::Error::msg)?;
            ensure!(probe.descriptor.id == *id, "候选模组 ID 不匹配");
            if probe.descriptor.jars.is_empty()
                && targets[&index]
                    .iter()
                    .any(|repair| !satisfies(repair, std::slice::from_ref(&probe.descriptor)))
            {
                return Ok(None);
            }
            if let Some((edge, can_expand)) =
                self.fixed_conflict(targets, selected, index, &probe.descriptor, false)
            {
                let detail = edge.detail();
                self.depth_limited |= can_expand;
                return Err(TopLevelConflict(detail).into());
            }
            let result = complete_candidate(&probe, release, file)
                .await
                .map(Arc::new)
                .map_err(|error| format!("{error:#}"));
            self.descriptors.insert(file.sha1().to_owned(), result);
            self.probes.remove(file.sha1());
        }
        let candidate = self
            .descriptors
            .get(file.sha1())
            .context("已达到远程模组元数据读取上限")?
            .clone()
            .map_err(anyhow::Error::msg)?;
        ensure!(candidate.descriptors[0].id == *id, "候选模组 ID 不匹配");
        if candidate.release_id == release.id && candidate.file == *file {
            return Ok(Some(candidate));
        }
        Ok(Some(Arc::new(Candidate {
            release_id: release.id.clone(),
            project_id: release.project_id.clone(),
            dependencies: release.dependencies.clone(),
            file: file.clone(),
            descriptors: candidate.descriptors.clone(),
        })))
    }

    fn fixed_conflict<'a>(
        &'a self,
        targets: &Targets<'_>,
        selected: &'a Selection,
        index: usize,
        owner: &'a FabricMod,
        include_replaceable: bool,
    ) -> Option<(Edge<'a>, bool)> {
        for (id, range) in &owner.breaks {
            let Some(provider) = installed_provider(self.installed, id).ok().flatten() else {
                continue;
            };
            if provider == index {
                continue;
            }
            let (descriptors, can_expand) = if let Some(candidate) = selected.get(&provider) {
                (&candidate.descriptors, false)
            } else if !targets.contains_key(&provider)
                && (include_replaceable || targets.len() >= self.max_replacements)
            {
                (&self.installed[provider].descriptors, true)
            } else {
                continue;
            };
            let matching = descriptors.iter().find(|item| {
                mod_ids(std::slice::from_ref(item)).any(|candidate| candidate == id.as_str())
                    && range.matches(&item.version) == Some(true)
            });
            if let Some(matching) = matching {
                return Some((
                    Edge {
                        owner_index: index,
                        owner,
                        target: id,
                        range,
                        required: false,
                        versions: vec![&matching.version],
                        valid: false,
                    },
                    can_expand,
                ));
            }
        }
        None
    }
}

#[derive(Debug)]
struct TopLevelConflict(String);

impl std::fmt::Display for TopLevelConflict {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for TopLevelConflict {}

fn candidate_rank(
    release: &Release,
    instance: &Instance,
    id: &str,
    constraints: &[&ModRepair],
    selected: &Selection,
) -> (usize, usize) {
    // API labels and links can differ from the JAR. Use them only to try likely
    // matches sooner. Validation still reads and checks every selected JAR.
    let label = release.version_number.as_str();
    let version = label
        .strip_prefix("mc")
        .and_then(|label| label.strip_prefix(&instance.game_version))
        .and_then(|label| label.strip_prefix('-'))
        .and_then(|label| {
            label
                .strip_suffix("-fabric")
                .or_else(|| label.strip_suffix("+fabric"))
        })
        .unwrap_or(label);
    let mismatches = if Version::parse(version).is_some() {
        constraints
            .iter()
            .filter(|repair| repair.id == id)
            .flat_map(|repair| &repair.requirements)
            .filter(|requirement| {
                range_matches(&requirement.range, version) == Some(requirement.excluded)
            })
            .count()
    } else {
        0
    };
    let mut dependency_mismatches = 0;
    if let Some(project) = release.project_id.as_deref() {
        for candidate in selected.values() {
            if let Some(other_project) = candidate.project_id.as_deref() {
                dependency_mismatches += release
                    .dependencies
                    .iter()
                    .filter_map(|link| link.required_release(other_project))
                    .filter(|version| *version != candidate.release_id)
                    .count();
            }
            // Candidate metadata was already verified. Its hard dependencies
            // can provide a version hint even when the API has no release pin.
            if Version::parse(version).is_some() {
                dependency_mismatches += candidate
                    .descriptors
                    .iter()
                    .filter(|descriptor| {
                        descriptor
                            .depends
                            .get(id)
                            .is_some_and(|range| range.matches(version) == Some(false))
                            || descriptor
                                .breaks
                                .get(id)
                                .is_some_and(|range| range.matches(version) == Some(true))
                    })
                    .count();
            }
            dependency_mismatches += candidate
                .dependencies
                .iter()
                .filter_map(|link| link.required_release(project))
                .filter(|version| *version != release.id)
                .count();
        }
    }
    (mismatches, dependency_mismatches)
}

fn release_file(release: &Release) -> Option<&ResourceFile> {
    let mut files = release
        .files
        .iter()
        .filter(|file| jar_path(Path::new(&file.filename)));
    let first = files.next()?;
    if first.primary {
        Some(first)
    } else {
        files.find(|file| file.primary).or(Some(first))
    }
}

async fn probe_candidate(file: &ResourceFile) -> Result<CandidateProbe> {
    let jar = RemoteJar::open(file).await?;
    let metadata = jar
        .entry("fabric.mod.json", METADATA_LIMIT)
        .await?
        .context("候选 JAR 缺少 Fabric 模组信息")?;
    let descriptor = parse_descriptor(&metadata)?;
    ensure!(descriptor.environment != "server", "候选模组仅支持服务端");
    Ok(CandidateProbe { descriptor, jar })
}

async fn complete_candidate(
    probe: &CandidateProbe,
    release: &Release,
    file: &ResourceFile,
) -> Result<Candidate> {
    let mut descriptors = vec![probe.descriptor.clone()];
    let mut budget = NESTED_LIMIT;
    for entry in &probe.descriptor.jars {
        let bytes = probe
            .jar
            .entry(&entry.file, budget)
            .await?
            .context("候选模组缺少声明的内置模组文件")?;
        budget -= bytes.len() as u64;
        collect_descriptors(Cursor::new(bytes), &mut descriptors, &mut budget, 1)?;
    }
    Ok(Candidate {
        release_id: release.id.clone(),
        project_id: release.project_id.clone(),
        dependencies: release.dependencies.clone(),
        file: file.clone(),
        descriptors,
    })
}

fn installed_provider(installed: &[InstalledMod], id: &str) -> Result<Option<usize>> {
    let mut exact = installed
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.descriptors.first().is_some_and(|item| item.id == id));
    if let Some((index, _)) = exact.next() {
        ensure!(exact.next().is_none(), "存在多个已启用的 {id} 模组");
        return Ok(Some(index));
    }
    let mut providers = installed
        .iter()
        .enumerate()
        .filter(|(_, entry)| mod_ids(&entry.descriptors).any(|candidate| candidate == id));
    let Some((index, _)) = providers.next() else {
        return Ok(None);
    };
    ensure!(
        providers.next().is_none(),
        "有多个模组提供 {id}，无法确定替换目标"
    );
    Ok(Some(index))
}

fn satisfies(repair: &ModRepair, descriptors: &[FabricMod]) -> bool {
    descriptors.iter().any(|item| {
        mod_ids(std::slice::from_ref(item)).any(|id| id == repair.id)
            && repair.requirements.iter().all(|requirement| {
                range_matches(&requirement.range, &item.version) == Some(!requirement.excluded)
            })
    })
}

fn destination_available(
    installed: &[InstalledMod],
    index: usize,
    selected: &Selection,
    filename: &str,
) -> Result<bool> {
    let original = &installed[index].archive.path;
    let destination = original.with_file_name(filename);
    if selected
        .values()
        .any(|candidate| same_filename(Path::new(&candidate.file.filename), Path::new(filename)))
    {
        return Ok(false);
    }
    Ok(same_filename(original, &destination)
        || selected
            .keys()
            .any(|&index| same_filename(&installed[index].archive.path, &destination))
        || !path_exists(&destination)?)
}

struct Edge<'a> {
    owner_index: usize,
    owner: &'a FabricMod,
    target: &'a str,
    range: &'a Dependency,
    required: bool,
    versions: Vec<&'a str>,
    valid: bool,
}

impl Edge<'_> {
    fn detail(&self) -> String {
        let range = match self.range {
            Dependency::Single(range) => range.clone(),
            Dependency::AnyOf(ranges) => ranges.join(" 或 "),
        };
        let versions = if self.versions.is_empty() {
            "未提供".to_owned()
        } else {
            self.versions.join("、")
        };
        let relation = match (self.required, self.valid) {
            (true, _) => "需要",
            (false, true) => "排除",
            (false, false) => "不兼容",
        };
        format!(
            "{} {} {relation} {} {range}（{versions}）",
            self.owner.id, self.owner.version, self.target,
        )
    }
}

fn relevant_edges<'a>(
    instance: &'a Instance,
    installed: &'a [InstalledMod],
    selected: &'a Selection,
    future: bool,
) -> Vec<Edge<'a>> {
    let mut affected = BTreeSet::new();
    for (&index, candidate) in selected {
        affected.extend(mod_ids(&installed[index].descriptors));
        affected.extend(mod_ids(&candidate.descriptors));
    }
    let descriptors = |index: usize, old: &'a InstalledMod| {
        if future && let Some(candidate) = selected.get(&index) {
            &candidate.descriptors
        } else {
            &old.descriptors
        }
    };
    let mut versions = BTreeMap::<&str, Vec<&str>>::new();
    versions.insert("minecraft", vec![&instance.game_version]);
    if let Some(loader) = instance.loader_version.as_deref() {
        versions.insert("fabricloader", vec![loader]);
    }
    for (index, old) in installed.iter().enumerate() {
        for item in descriptors(index, old) {
            for id in mod_ids(std::slice::from_ref(item)) {
                let available = versions.entry(id).or_default();
                if !available.contains(&item.version.as_str()) {
                    available.push(&item.version);
                }
            }
        }
    }
    let mut edges = Vec::new();
    for (index, old) in installed.iter().enumerate() {
        let replaces_owner = selected.contains_key(&index);
        for owner in descriptors(index, old) {
            let previous = old.descriptors.iter().find(|item| item.id == owner.id);
            for (required, dependencies) in [(true, &owner.depends), (false, &owner.breaks)] {
                for (id, range) in dependencies {
                    if !replaces_owner && !affected.contains(id.as_str()) {
                        continue;
                    }
                    let available = versions.get(id.as_str()).cloned().unwrap_or_default();
                    let valid =
                        if available.is_empty() && matches!(id.as_str(), "java" | "fabricloader") {
                            previous.is_some_and(|old| {
                                let old_ranges = if required { &old.depends } else { &old.breaks };
                                old_ranges.get(id) == Some(range)
                            })
                        } else {
                            matches_any_versions(range, &available) == Some(required)
                        };
                    edges.push(Edge {
                        owner_index: index,
                        owner,
                        target: id,
                        range,
                        required,
                        versions: available,
                        valid,
                    });
                }
            }
        }
    }
    edges
}

fn incompatible<'a>(
    instance: &'a Instance,
    installed: &'a [InstalledMod],
    selected: &'a Selection,
) -> Option<Edge<'a>> {
    relevant_edges(instance, installed, selected, true)
        .into_iter()
        .find(|edge| !edge.valid)
}

fn findings(instance: &Instance, installed: &[InstalledMod], selected: &Selection) -> Vec<String> {
    let mut conflicts = BTreeSet::new();
    for edge in relevant_edges(instance, installed, selected, false) {
        if !edge.valid {
            conflicts.insert(format!("当前冲突：{}", edge.detail()));
        }
    }
    let changed = selected
        .values()
        .map(|candidate| candidate.descriptors[0].id.as_str())
        .collect::<BTreeSet<_>>();
    let mut compatibility = BTreeSet::new();
    for edge in relevant_edges(instance, installed, selected, true) {
        if !edge.versions.is_empty()
            && !builtin(edge.target)
            && (changed.contains(edge.target) || changed.contains(edge.owner.id.as_str()))
        {
            compatibility.insert(format!("替换后：{}", edge.detail()));
        }
    }
    conflicts.into_iter().chain(compatibility).collect()
}

pub(crate) async fn apply(
    plan: RepairPlan,
    game_dir: &Path,
    instance: &Instance,
    mut progress: impl FnMut(&str),
) -> Result<Vec<ReinstalledMod>> {
    ensure!(
        &plan.0.instance == instance,
        "实例配置已变化，请重新分析兼容方案"
    );
    let initial_check = Arc::clone(&plan.0);
    let game_dir = game_dir.to_owned();
    let workspace = tokio::task::spawn_blocking(move || {
        ensure!(
            fs::canonicalize(game_dir)? == initial_check.game,
            "实例的游戏目录已变化，请重新分析兼容方案"
        );
        verify_installation(&initial_check)?;
        Workspace::new(&initial_check.game)
    })
    .await??;
    let mut staged = Vec::with_capacity(plan.0.selected.len());
    for candidate in plan.0.selected.values() {
        progress(&format!("正在下载 {}…", candidate.file.filename));
        let file = resources::install(
            &workspace.staged,
            ResourceKind::Mod,
            &candidate.file,
            |_, _| {},
        )
        .await?;
        staged.push(file);
    }
    progress("正在替换模组并保留原文件…");
    tokio::task::spawn_blocking(move || {
        let _workspace = workspace;
        commit_plan(&plan.0, staged)
    })
    .await?
}

fn commit_plan(plan: &PreparedRepair, staged: Vec<PathBuf>) -> Result<Vec<ReinstalledMod>> {
    for (candidate, file) in plan.selected.values().zip(&staged) {
        ensure!(
            mod_index::archive_hash(file).as_deref() == Some(candidate.file.sha1())
                && read_descriptors(file)?.as_deref() == Some(&candidate.descriptors),
            "下载的模组文件与确认的版本不同"
        );
    }
    let trash = resolve_directory(&plan.game, &Path::new(RESOURCE_TRASH).join("mods"), true)?
        .context("无法打开资源回收站")?;
    let mut replacements = Vec::with_capacity(staged.len());
    for (&index, staged) in plan.selected.keys().zip(staged) {
        let original = &plan.installed[index].archive.path;
        let backup = backup_path(&trash, original)?;
        replacements.push(Replacement {
            original: original.clone(),
            staged,
            backup,
        });
    }
    verify_installation(plan)?;
    commit(&plan.mods, &replacements)?;
    Ok(plan
        .changes
        .iter()
        .map(|change| ReinstalledMod {
            id: change.id.clone(),
            old_version: change.old_version.clone(),
            new_version: change.new_version.clone(),
        })
        .collect())
}

fn verify_installation(plan: &PreparedRepair) -> Result<()> {
    let mods = resolve_directory(&plan.game, Path::new("mods"), false)?
        .context("找不到实例的 mods 目录")?;
    let current = scan_stamps(&mods)?;
    ensure!(
        mods == plan.mods
            && current
                .iter()
                .eq(plan.installed.iter().map(|entry| &entry.archive)),
        "实例中的模组已变化，请重新分析兼容方案"
    );
    for archive in &plan.installed {
        ensure!(
            mod_index::archive_hash(&archive.archive.path).as_deref()
                == Some(archive.sha1.as_str()),
            "实例中的模组已变化，请重新分析兼容方案"
        );
    }
    Ok(())
}

fn backup_path(directory: &Path, original: &Path) -> Result<PathBuf> {
    let name = original.file_name().context("原模组文件名无效")?;
    let path = directory.join(name);
    if !path_exists(&path)? {
        return Ok(path);
    }
    let stem = original.file_stem().context("原模组文件名无效")?;
    for suffix in 1..=10_000 {
        let candidate = directory.join(format!("{} ({suffix}).jar", stem.to_string_lossy()));
        if !path_exists(&candidate)? {
            return Ok(candidate);
        }
    }
    bail!("回收站内同名模组过多：{}", name.to_string_lossy());
}

#[cfg(test)]
mod tests {
    use std::fs::FileTimes;

    use serde_json::{Value, json};

    use super::*;

    #[test]
    fn finds_a_joint_replacement_without_upgrading_iris() -> Result<()> {
        let fixture = Workspace::new(&std::env::temp_dir())?;
        let instance = Instance {
            name: None,
            id: "fixture".into(),
            game_version: "26.3".into(),
            loader: LoaderKind::Fabric,
            loader_version: Some("0.20.1".into()),
            uses_optifine: false,
            modpack_id: None,
        };
        let installed_mod = |descriptor: Value| -> Result<InstalledMod> {
            let descriptor: FabricMod = serde_json::from_value(descriptor)?;
            Ok(InstalledMod {
                archive: ArchiveStamp {
                    path: fixture.root.join(format!("{}.jar", descriptor.id)),
                    size: 1,
                    modified: None,
                },
                sha1: "0".repeat(40),
                descriptors: vec![descriptor],
            })
        };
        let installed = [
            installed_mod(json!({"id":"iris","version":"1.11.7","depends":{"sodium":"0.9.x"}}))?,
            installed_mod(
                json!({"id":"sodium","version":"0.9.4-beta.2","breaks":{"iris":"<=1.12.0"}}),
            )?,
            installed_mod(
                json!({"id":"sodium-extra","version":"0.9.7-beta.2","depends":{"sodium":"=0.9.4-beta.2"}}),
            )?,
        ];
        let mut search = Search {
            cache: &fixture.root,
            instance: &instance,
            installed: &installed,
            releases: HashMap::from([(0, Ok(Arc::from(Vec::<Release>::new())))]),
            probes: HashMap::new(),
            descriptors: HashMap::new(),
            remote_reads: 0,
            states: 0,
            max_replacements: 0,
            depth_limited: false,
            progress: |_: &str| panic!("fixture should never fetch remote metadata"),
        };
        for (index, descriptors) in [
            (
                1,
                vec![
                    json!({"id":"sodium","version":"0.9.4-beta.1","breaks":{"iris":"<=1.12.0"}}),
                    json!({"id":"sodium","version":"0.9.3-beta.3"}),
                ],
            ),
            (
                2,
                vec![
                    json!({"id":"sodium-extra","version":"0.9.6-beta.3","depends":{"sodium":"=0.9.3-beta.4"}}),
                    json!({"id":"sodium-extra","version":"0.9.6-beta.2","depends":{"sodium":"=0.9.3-beta.3"}}),
                ],
            ),
        ] {
            let mut releases = Vec::<Release>::new();
            for (order, descriptor) in descriptors.into_iter().enumerate() {
                let hash = format!("{:040x}", 100 * index + order);
                let file: ResourceFile = serde_json::from_value(json!({
                    "url": "https://cdn.modrinth.com/fixture.jar",
                    "filename": format!("fixture-{index}-{order}.jar"),
                    "primary": true,
                    "size": 10,
                    "hashes": {"sha1": hash}
                }))?;
                let release = serde_json::from_value(json!({
                    "id": format!("fixture-{index}-{order}"),
                    "version_number": descriptor["version"],
                    "game_versions": ["26.3"],
                    "loaders": ["fabric"],
                    "files": [file_value(&file)]
                }))?;
                releases.push(release);
                search.descriptors.insert(
                    hash,
                    Ok(Arc::new(Candidate {
                        release_id: format!("fixture-{index}-{order}"),
                        project_id: None,
                        dependencies: Vec::new(),
                        file,
                        descriptors: vec![serde_json::from_value(descriptor)?],
                    })),
                );
            }
            search.releases.insert(index, Ok(releases.into()));
        }
        let repair = ModRepair {
            id: "sodium".into(),
            requirements: vec![VersionRequirement {
                range: "=0.9.4-beta.2".into(),
                excluded: true,
            }],
        };
        let selected = tokio::runtime::Runtime::new()?.block_on(search.solve(&[repair]))?;
        assert_eq!(selected.keys().copied().collect::<Vec<_>>(), [1, 2]);
        assert_eq!(selected[&1].descriptors[0].version, "0.9.3-beta.3");
        assert_eq!(selected[&2].descriptors[0].version, "0.9.6-beta.2");
        let findings = findings(&instance, &installed, &selected);
        assert!(
            findings
                .iter()
                .any(|line| line.contains("当前冲突") && line.contains("iris"))
        );
        assert!(
            findings
                .iter()
                .any(|line| line.contains("sodium-extra") && line.contains("=0.9.3-beta.3"))
        );
        Ok(())
    }

    fn file_value(file: &ResourceFile) -> Value {
        json!({
            "url": file.url,
            "filename": file.filename,
            "primary": file.primary,
            "size": file.size,
            "hashes": {"sha1": file.sha1()}
        })
    }

    #[test]
    fn rejects_changes_to_an_unreplaced_archive_with_the_same_stamp() -> Result<()> {
        let fixture = Workspace::new(&std::env::temp_dir())?;
        let game = fs::canonicalize(&fixture.root)?;
        let mods = resolve_directory(&game, Path::new("mods"), true)?.unwrap();
        let path = mods.join("unchanged.jar");
        let result = (|| {
            fs::write(&path, b"before")?;
            let archive = scan_stamps(&mods)?.remove(0);
            let modified = archive
                .modified
                .context("test fixture does not support modification times")?;
            let sha1 = mod_index::archive_hash(&path).unwrap();
            let prepared = PreparedRepair {
                instance: Instance {
                    name: None,
                    id: "fixture".into(),
                    game_version: "26.3".into(),
                    loader: LoaderKind::Fabric,
                    loader_version: Some("0.20.1".into()),
                    uses_optifine: false,
                    modpack_id: None,
                },
                game,
                mods: mods.clone(),
                installed: vec![InstalledMod {
                    archive,
                    sha1,
                    descriptors: Vec::new(),
                }],
                selected: Selection::new(),
                changes: Vec::new(),
                findings: Vec::new(),
            };
            verify_installation(&prepared)?;
            fs::write(&path, b"edited")?;
            OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_times(FileTimes::new().set_modified(modified))?;
            assert_eq!(scan_stamps(&mods)?, [prepared.installed[0].archive.clone()]);
            assert!(verify_installation(&prepared).is_err());
            Ok(())
        })();
        let _ = fs::remove_file(path);
        let _ = fs::remove_dir(mods);
        result
    }
}
