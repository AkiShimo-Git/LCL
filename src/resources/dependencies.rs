use std::{collections::HashMap, path::Path};

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{Project, Release, ResourceKind, cached_metadata, project_api_url};

#[derive(Clone, Debug, Deserialize, PartialEq)]
pub struct ReleaseDependency {
    project_id: Option<String>,
    version_id: Option<String>,
    dependency_type: DependencyType,
}

impl ReleaseDependency {
    pub(crate) fn required_release(&self, project: &str) -> Option<&str> {
        if self.dependency_type == DependencyType::Required
            && self.project_id.as_deref() == Some(project)
        {
            self.version_id.as_deref()
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum DependencyType {
    Required,
    Optional,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectDependency {
    pub project: Project,
    pub kind: ResourceKind,
    pub required: bool,
}

#[derive(Deserialize)]
struct DependencyList {
    projects: Vec<DependencyProject>,
    versions: Vec<DependencyVersion>,
}

#[derive(Deserialize)]
struct DependencyProject {
    id: String,
    title: String,
    description: String,
    project_type: String,
    icon_url: Option<String>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    downloads: Option<u64>,
    updated: Option<String>,
}

#[derive(Deserialize)]
struct DependencyVersion {
    id: String,
    project_id: String,
}

pub async fn project_dependencies(
    root: &Path,
    project: &Project,
    releases: &[Release],
    refresh: bool,
) -> Result<Vec<ProjectDependency>> {
    let links = releases
        .iter()
        .flat_map(|release| &release.dependencies)
        .filter(|link| link.dependency_type != DependencyType::Other);
    if links.clone().next().is_none() {
        return Ok(Vec::new());
    }

    let dependencies: DependencyList =
        cached_metadata(root, project_api_url(project, "/dependencies")?, refresh)
            .await
            .context("读取 Modrinth 项目依赖失败")?;
    let projects_by_version: HashMap<_, _> = dependencies
        .versions
        .iter()
        .map(|version| (version.id.as_str(), version.project_id.as_str()))
        .collect();
    let mut required_by_id = HashMap::new();
    for link in links {
        let id = link.project_id.as_deref().or_else(|| {
            let version_id = link.version_id.as_deref()?;
            projects_by_version.get(version_id).copied()
        });
        if let Some(id) = id.filter(|id| *id != project.id) {
            *required_by_id.entry(id).or_insert(false) |=
                link.dependency_type == DependencyType::Required;
        }
    }

    let mut result: Vec<_> = dependencies
        .projects
        .into_iter()
        .filter_map(|item| {
            let required = required_by_id.remove(item.id.as_str())?;
            let kind = ResourceKind::ALL.into_iter().find(|kind| {
                kind.facet().strip_prefix("project_type:") == Some(item.project_type.as_str())
            })?;
            Some(ProjectDependency {
                project: Project {
                    id: item.id,
                    title: item.title,
                    description: item.description,
                    author: None,
                    icon_url: item.icon_url,
                    categories: item.categories,
                    display_categories: Vec::new(),
                    versions: item.game_versions,
                    downloads: item.downloads,
                    updated_at: item.updated,
                },
                kind,
                required,
            })
        })
        .collect();
    result.sort_by(|left, right| {
        right
            .required
            .cmp(&left.required)
            .then_with(|| left.project.title.cmp(&right.project.title))
            .then_with(|| left.project.id.cmp(&right.project.id))
    });
    Ok(result)
}
