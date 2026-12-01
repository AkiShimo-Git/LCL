use std::sync::LazyLock;

use regex::Regex;

use crate::mod_repair::{ModRepair, VersionRequirement};

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub(crate) enum Recovery {
    Retry,
    Java,
    Memory,
    Repair,
    Mods,
    Account,
    Directory,
    Log,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Diagnosis {
    pub title: &'static str,
    pub summary: &'static str,
    pub steps: &'static [&'static str],
    pub recovery: Recovery,
    pub evidence: Option<String>,
    pub mod_repairs: Vec<ModRepair>,
    pub mod_repair_alternative: Vec<ModRepair>,
}

struct Rule {
    launcher: &'static [&'static str],
    game: &'static [&'static str],
    title: &'static str,
    summary: &'static str,
    steps: &'static [&'static str],
    recovery: Recovery,
}

// Match specific failures before broad errors that often appear as consequences.
const RULES: &[Rule] = &[
    Rule {
        launcher: &["(os error 112)", "(os error 39)", "no space left on device"],
        game: &[
            "no space left on device",
            "there is not enough space on the disk",
        ],
        title: "磁盘剩余空间不足",
        summary: "游戏或 Java 无法继续写入文件。",
        steps: &["检查游戏目录和系统盘的剩余空间，释放空间后重新启动。"],
        recovery: Recovery::Directory,
    },
    Rule {
        launcher: &["(os error 5)", "(os error 32)", "permission denied"],
        game: &[],
        title: "无法访问启动所需文件",
        summary: "系统拒绝了文件访问，或文件正被其他程序占用。",
        steps: &[
            "关闭其他正在使用此实例的游戏或启动器。",
            "检查游戏目录是否可写，然后重试。",
        ],
        recovery: Recovery::Directory,
    },
    Rule {
        launcher: &[
            "无法找到游戏目录",
            "找不到所选的游戏目录",
            "游戏目录含有不支持的字符",
            "游戏目录无效",
        ],
        game: &[],
        title: "游戏目录不可用",
        summary: "启动器无法从所选位置加载实例。",
        steps: &["在实例库中确认目录路径正确，且所在磁盘已连接。"],
        recovery: Recovery::Directory,
    },
    Rule {
        launcher: &[
            "无法连接微软登录服务",
            "无法连接 xbox 登录服务",
            "无法连接 xbox 授权服务",
            "无法连接 minecraft 登录服务",
            "无法连接 minecraft 玩家资料服务",
            "无法初始化登录网络连接",
            "无法初始化网络连接",
            "dns error",
            "connection refused",
            "connection reset",
            "connection timed out",
            "operation timed out",
            "certificate verify failed",
            "(os error 11001)",
            "(os error 10060)",
            "(os error 10061)",
        ],
        game: &[
            "failed to download required files",
            "failed to download libraries",
        ],
        title: "无法连接所需服务",
        summary: "启动所需的登录或下载请求未完成。",
        steps: &["检查网络和代理设置，连接恢复后重试启动。"],
        recovery: Recovery::Retry,
    },
    Rule {
        launcher: &[
            "没有 minecraft java 版玩家档案",
            "没有购买 minecraft java 版",
        ],
        game: &[],
        title: "账号没有可用的 Minecraft Java 版档案",
        summary: "登录服务未找到当前账号的游戏档案。",
        steps: &["确认该微软账号拥有 Minecraft Java 版，并已在官网创建玩家档案。"],
        recovery: Recovery::Account,
    },
    Rule {
        launcher: &["请先登录 minecraft 正版账号或选择离线账号"],
        game: &[],
        title: "缺少可用的游戏账号",
        summary: "启动游戏需要选中一个可用账号。",
        steps: &["打开账号中心，登录微软账号或添加离线账号，然后重试。"],
        recovery: Recovery::Account,
    },
    Rule {
        launcher: &[
            "请先登录 microsoft 账号",
            "登录会话已失效",
            "微软登录会话",
            "无法读取本地登录会话",
            "无法完成微软登录",
            "minecraft 登录失败",
            "微软登录失败",
            "xbox 登录失败",
            "还没有 xbox 个人资料",
            "到 xbox 完成年龄验证",
            "监护人在微软家庭设置中授权",
            "minecraft 拒绝了此应用的登录请求",
            "微软或 minecraft 登录服务返回了无法处理的响应",
        ],
        game: &[],
        title: "账号登录未完成",
        summary: "当前账号无法获取可用于启动游戏的会话。",
        steps: &["在账号中心检查当前账号并重新登录，或切换到其他可用账号。"],
        recovery: Recovery::Account,
    },
    Rule {
        launcher: &["游戏内存应在 512 至 32768 mb 之间"],
        game: &[
            "could not reserve enough space",
            "error occurred during initialization of vm: unable to allocate",
            "native memory allocation (malloc) failed",
            "native memory allocation (mmap) failed",
            "there is insufficient memory for the java runtime environment to continue",
            "the paging file is too small for this operation to complete",
            "invalid maximum heap size",
            "maximum heap size is too large",
        ],
        title: "Java 无法分配启动内存",
        summary: "设置的内存超出可用范围，或当前系统可用内存不足。",
        steps: &[
            "在实例设置中将内存分配改为「自动」，或调低手动分配的内存。",
            "关闭占用内存较高的程序后重试。",
        ],
        recovery: Recovery::Memory,
    },
    Rule {
        launcher: &[],
        game: &[
            "java.lang.outofmemoryerror: java heap space",
            "java.lang.outofmemoryerror: gc overhead limit exceeded",
        ],
        title: "游戏可用内存不足",
        summary: "游戏运行时耗尽了 Java 堆内存。",
        steps: &[
            "在系统有剩余内存时，适当调高实例的内存设置。",
            "也可以减少高负载模组或资源包后重试。",
        ],
        recovery: Recovery::Memory,
    },
    Rule {
        launcher: &[
            "找不到设置中的 java 路径",
            "需要 64 位 java",
            "请在设置中指定 java 路径",
            "读取 mojang java 运行时清单失败",
            "下载 java 运行时清单失败",
            "解析 java 运行时清单失败",
            "下载的 java 运行时无法启动",
            "无法启动 minecraft 的 java 进程",
        ],
        game: &[
            "unsupportedclassversionerror",
            "has been compiled by a more recent version of the java runtime",
            "only recognizes class file versions up to",
            "unsupported class file major version",
            "java version is not supported",
            "could not find java se runtime environment",
            "could not find java.dll",
            "unrecognized vm option",
            "is not a valid win32 application",
        ],
        title: "需要更换 Java",
        summary: "当前实例所用的 Java 路径、版本或启动参数与游戏要求不匹配。",
        steps: &[
            "在 Java 选择中切换到「自动选择 Java」，或选择符合游戏要求的 64 位 Java，保存后重试。",
        ],
        recovery: Recovery::Java,
    },
    Rule {
        launcher: &[],
        game: &[
            "incompatible mods found",
            "有不兼容的模组",
            "modresolutionexception",
            "missing or unsupported mandatory dependencies",
            "modloadingexception",
            "mod loading has failed",
            "duplicate mods found",
            "duplicate mod id",
            "mixinapplyerror",
            "invalidmixinexception",
            "injectionerror: critical injection failure",
            "failed to load mods",
        ],
        title: "模组缺少依赖或不兼容",
        summary: "模组加载器报告了依赖、版本或加载冲突。",
        steps: &[
            "查看日志中加载器列出的模组和所需版本，安装匹配当前游戏及加载器的依赖。",
            "在模组管理中逐个禁用最近新增或更新的模组，重试以定位冲突。",
        ],
        recovery: Recovery::Mods,
    },
    Rule {
        launcher: &[],
        game: &[
            "glfw error 65542",
            "glfw error 65543",
            "the driver does not appear to support opengl",
            "failed to create an opengl context",
            "pixel format not accelerated",
            "failed to create window: opengl",
        ],
        title: "显卡驱动或 OpenGL 初始化失败",
        summary: "游戏无法建立当前版本所需的图形环境。",
        steps: &[
            "更新显卡厂商提供的驱动后重试。",
            "有多块显卡时，在 Windows 图形设置中为游戏所用的 Java 选择高性能显卡。",
        ],
        recovery: Recovery::Log,
    },
    Rule {
        launcher: &[
            "请先安装游戏实例",
            "游戏文件缺失",
            "读取加载器配置失败",
            "加载器配置与 minecraft",
            "无法读取已安装版本",
            "minecraft 版本元数据读取失败",
            "版本元数据与选择的版本不一致",
            "读取旧版游戏资源索引失败",
            "原生库解压任务中断",
            "启动参数占位符未闭合",
            "未知启动参数",
            "请在原启动器中修复",
            "minecraft 版本继承链无效",
            "minecraft 版本配置与目录名称不一致",
            "minecraft 版本缺少客户端配置",
            "的版本配置格式无效",
            "的版本配置:",
        ],
        game: &[
            "could not find or load main class",
            "error: unable to access jarfile",
            "invalid or corrupt jarfile",
            "failed to load the lwjgl library",
            "couldn't load lwjgl library",
            "zip end header not found",
        ],
        title: "游戏文件缺失或损坏",
        summary: "启动所需的游戏文件、库或版本配置不完整。",
        steps: &["修复此实例的游戏文件后再启动。外部实例请使用原启动器修复。"],
        recovery: Recovery::Repair,
    },
    Rule {
        launcher: &[],
        game: &[
            "exception_access_violation",
            "a fatal error has been detected by the java runtime environment",
        ],
        title: "Java 进程发生底层崩溃",
        summary: "Java 或其加载的本地程序库异常退出。",
        steps: &[
            "打开日志查看崩溃报告中的 Problematic frame，确认涉及的驱动或程序库。",
            "尝试切换实例使用的 Java 后重试。",
        ],
        recovery: Recovery::Log,
    },
];

pub(crate) fn diagnose(error: &str, output: &str) -> Diagnosis {
    let lower_error = error.to_ascii_lowercase();
    let lower_output = output.to_ascii_lowercase();
    for rule in RULES {
        let evidence = match_signature(error, &lower_error, rule.launcher)
            .or_else(|| match_signature(output, &lower_output, rule.game));
        if rule.recovery == Recovery::Mods
            && let Some(repairs) = dependency_repairs(output)
        {
            return Diagnosis {
                title: "模组依赖版本不兼容",
                summary: "已安装的模组版本无法满足当前实例的依赖要求。",
                steps: &["检查依赖关系，查找可以一起安装的兼容版本。"],
                recovery: rule.recovery,
                evidence: Some(repairs.evidence),
                mod_repairs: repairs.primary,
                mod_repair_alternative: repairs.alternative,
            };
        }
        if let Some(evidence) = evidence {
            return Diagnosis {
                title: rule.title,
                summary: rule.summary,
                steps: rule.steps,
                recovery: rule.recovery,
                evidence: Some(evidence.to_owned()),
                mod_repairs: Vec::new(),
                mod_repair_alternative: Vec::new(),
            };
        }
    }
    Diagnosis {
        title: "无法确定退出原因",
        summary: "本次启动信息不足，暂时无法定位具体问题。",
        steps: &["查看本次游戏日志中的最后一条错误，也可以重试启动。"],
        recovery: Recovery::Log,
        evidence: exit_code(error),
        mod_repairs: Vec::new(),
        mod_repair_alternative: Vec::new(),
    }
}

struct DependencyConflict<'a> {
    owner: &'a str,
    owner_version: &'a str,
    dependency: &'a str,
    dependency_versions: &'a str,
    requirement: VersionRequirement,
}

impl DependencyConflict<'_> {
    fn evidence(&self) -> String {
        let source = if valid_version(self.owner_version) {
            format!("{} {}", self.owner, self.owner_version)
        } else {
            self.owner.to_owned()
        };
        let versions = self.requirement.range.replace(" || ", " 或 ");
        let mut detail = if self.requirement.excluded {
            format!("{source} 与 {} {versions} 不兼容", self.dependency)
        } else {
            format!("{source} 需要 {} {versions}", self.dependency)
        };
        if self.dependency_versions.len() <= 128
            && self.dependency_versions.split('/').all(valid_version)
        {
            detail.push_str(&format!("（已安装 {}）", self.dependency_versions));
        }
        detail
    }
}

struct DependencyRepairs {
    primary: Vec<ModRepair>,
    alternative: Vec<ModRepair>,
    evidence: String,
}

fn dependency_repairs(output: &str) -> Option<DependencyRepairs> {
    let lines = || output.lines().filter(|line| line.len() <= 2048);
    let conflicts = lines()
        .filter_map(parse_dependency_conflict)
        .collect::<Vec<_>>();
    if conflicts.is_empty() {
        return None;
    }
    let mut repairs = Vec::new();
    for (id, installed_version, requirement) in lines().filter_map(parse_recommended_replacement) {
        if conflicts
            .iter()
            .any(|conflict| id == conflict.owner || id == conflict.dependency)
        {
            if requirement.range.strip_prefix('=') != Some(installed_version) {
                add_requirement(&mut repairs, id, requirement);
            }
            if let Some(requirement) = exclude_installed_version(installed_version) {
                add_requirement(&mut repairs, id, requirement);
            }
        }
    }
    let recommended = repairs.clone();
    let mut alternative = Vec::new();
    let mut evidence = Vec::new();
    for conflict in conflicts {
        if evidence.len() < 3 {
            let detail = conflict.evidence();
            if !evidence.contains(&detail) {
                evidence.push(detail);
            }
        }
        let owner_is_recommended = recommended.iter().any(|repair| repair.id == conflict.owner);
        if !owner_is_recommended {
            add_requirement(
                &mut repairs,
                conflict.dependency,
                conflict.requirement.clone(),
            );
        }
        if let Some(requirement) = exclude_installed_version(conflict.owner_version)
            .filter(|_| !owner_is_recommended && replaceable_mod(conflict.owner))
        {
            add_requirement(&mut alternative, conflict.owner, requirement);
        } else {
            add_requirement(&mut alternative, conflict.dependency, conflict.requirement);
        }
    }
    if alternative == repairs {
        alternative.clear();
    }
    Some(DependencyRepairs {
        primary: repairs,
        alternative,
        evidence: evidence.join("\n"),
    })
}

fn exclude_installed_version(version: &str) -> Option<VersionRequirement> {
    valid_version(version).then(|| VersionRequirement {
        range: format!("={version}"),
        excluded: true,
    })
}

fn add_requirement(repairs: &mut Vec<ModRepair>, id: &str, requirement: VersionRequirement) {
    if let Some(repair) = repairs.iter_mut().find(|repair| repair.id == id) {
        if !repair.requirements.contains(&requirement) {
            repair.requirements.push(requirement);
        }
    } else {
        repairs.push(ModRepair {
            id: id.to_owned(),
            requirements: vec![requirement],
        });
    }
}

fn parse_dependency_conflict(line: &str) -> Option<DependencyConflict<'_>> {
    static ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"\b[Mm]od\s+['‘][^\r\n]{1,120}?['’]\s+\((?P<owner>[a-z][a-z0-9_-]{0,63})\)\s+(?P<owner_version>\S+)\s+",
        r"(?P<relation>requires|is incompatible with)\s+(?P<range>.+?)\s+of\s+",
        r"mod\s+['‘][^\r\n]{1,120}?['’]\s+\((?P<dependency>[a-z][a-z0-9_-]{0,63})\),\s+",
        r"(?:but only the wrong versions? (?:is|are) present:|yet (?:a )?conflicting versions? (?:is|are) present:)\s*(?P<installed>\S+)",
    )).expect("valid Fabric dependency pattern")
    });
    static CHINESE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"模组\s*['‘][^\r\n]{1,120}?['’]\s*\((?P<owner>[a-z][a-z0-9_-]{0,63})\)\s+(?P<owner_version>\S+)\s+",
        r"(?P<relation>需要|与)\s*模组\s*['‘][^\r\n]{1,120}?['’]\s*\((?P<dependency>[a-z][a-z0-9_-]{0,63})\)\s*的\s*",
        r"(?P<range>.+?)\s*(?:不兼容\s*)?[,，]\s*但已经安装了的版本\s*(?:是\s*)?(?P<installed>\S+)",
    )).expect("valid Chinese Fabric dependency pattern")
    });
    let captures = ENGLISH.captures(line).or_else(|| CHINESE.captures(line))?;
    let owner = captures.name("owner")?.as_str();
    let owner_version = captures.name("owner_version")?.as_str();
    let dependency = captures.name("dependency")?.as_str();
    let dependency_versions = captures
        .name("installed")?
        .as_str()
        .trim_end_matches(['!', '！']);
    let range = parse_version_range(captures.name("range")?.as_str())?;
    let excluded = matches!(
        captures.name("relation")?.as_str(),
        "is incompatible with" | "与"
    );
    (owner != dependency && replaceable_mod(dependency)).then_some(DependencyConflict {
        owner,
        owner_version,
        dependency,
        dependency_versions,
        requirement: VersionRequirement { range, excluded },
    })
}

fn parse_recommended_replacement(line: &str) -> Option<(&str, &str, VersionRequirement)> {
    static ENGLISH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?:^|\s)-\s*Replace mod\s+['‘][^\r\n]{1,120}?['’]\s+\(([a-z][a-z0-9_-]{0,63})\)\s+(\S+)",
        r"(?:\s+\(.+?\))?\s+with\s+(.+?)\s*(?: that is compatible with:|\.)\s*$",
    )).expect("valid Fabric replacement pattern")
    });
    static CHINESE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
        r"(?:^|\s)-\s*将\s*模组\s*['‘][^\r\n]{1,120}?['’]\s*\(([a-z][a-z0-9_-]{0,63})\)\s+(\S+?)",
        r"(?:\s*[（(].+?[）)])?\s+替换为\s*(?:与这一模组兼容的\s*)?(.+?)\s*[：。]\s*$",
    )).expect("valid Chinese Fabric replacement pattern")
    });
    let captures = ENGLISH.captures(line).or_else(|| CHINESE.captures(line))?;
    let id = captures.get(1)?.as_str();
    let installed_version = captures.get(2)?.as_str();
    let range = parse_version_range(captures.get(3)?.as_str())?;
    replaceable_mod(id).then_some((
        id,
        installed_version,
        VersionRequirement {
            range,
            excluded: false,
        },
    ))
}

fn replaceable_mod(id: &str) -> bool {
    !matches!(
        id,
        "minecraft" | "java" | "fabricloader" | "quilt_loader" | "forge" | "neoforge"
    )
}

fn parse_version_range(range: &str) -> Option<String> {
    let mut intervals = Vec::new();
    for interval in range.split([',', '、']) {
        let mut tail = interval;
        while let Some((before, after)) = tail
            .match_indices(" or ")
            .map(|(at, delimiter)| tail.split_at(at + delimiter.len()))
            .find(|(_, after)| !after.starts_with("later") && !after.starts_with("earlier"))
        {
            intervals.push(parse_version_interval(before.strip_suffix(" or ")?)?);
            tail = after;
        }
        for part in tail.split(" 或 ") {
            intervals.push(parse_version_interval(part)?);
        }
    }
    Some(intervals.join(" || "))
}

fn valid_version(version: &str) -> bool {
    static VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^[0-9A-Za-z][0-9A-Za-z._+\-]{0,63}$").expect("valid version pattern")
    });
    VERSION.is_match(version)
}

fn parse_version_interval(interval: &str) -> Option<String> {
    static WILDCARD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^\d+(?:\.\d+)?\.x$").expect("valid version wildcard pattern")
    });
    static ENGLISH_BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^any version between (\S+) \((inclusive|exclusive)\) and (\S+) \((inclusive|exclusive)\)$")
            .expect("valid Fabric version interval pattern")
    });
    static CHINESE_BETWEEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^从\s*(\S+?)\s*（(含|不含)）\s*到\s*(\S+?)\s*（(含|不含)）\s*的任意版本$")
            .expect("valid Chinese Fabric version interval pattern")
    });
    let interval = interval
        .trim()
        .trim_start_matches("or ")
        .trim_start_matches("或 ");
    if matches!(interval, "any version" | "任意版本") {
        return Some("*".into());
    }
    if let Some(captures) = ENGLISH_BETWEEN
        .captures(interval)
        .or_else(|| CHINESE_BETWEEN.captures(interval))
    {
        let (min, min_kind, max, max_kind) =
            (&captures[1], &captures[2], &captures[3], &captures[4]);
        let min_operator = if matches!(min_kind, "inclusive" | "含") {
            ">="
        } else {
            ">"
        };
        let max_operator = if matches!(max_kind, "inclusive" | "含") {
            "<="
        } else {
            "<"
        };
        return (valid_version(min) && valid_version(max))
            .then(|| format!("{min_operator}{min} {max_operator}{max}"));
    }
    if let Some(wildcard) = interval
        .strip_prefix("any ")
        .and_then(|rest| rest.strip_suffix(" version"))
        .or_else(|| {
            interval
                .strip_prefix("任意 ")
                .and_then(|rest| rest.strip_suffix(" 版本"))
        })
        .filter(|wildcard| WILDCARD.is_match(wildcard))
    {
        return Some(wildcard.into());
    }
    for (prefix, suffix, operator) in [
        ("version ", " or later", ">="),
        ("version ", " or earlier", "<="),
        ("any version after ", "", ">"),
        ("any version before ", "", "<"),
        ("version ", "", "="),
        ("", "及以上版本", ">="),
        ("", "及以下版本", "<="),
        ("", "以上任意版本", ">"),
        ("", "以下任意版本", "<"),
        ("", "版本", "="),
    ] {
        if let Some(version) = interval
            .strip_prefix(prefix)
            .and_then(|rest| rest.strip_suffix(suffix))
        {
            let version = version.trim();
            if valid_version(version) {
                return Some(format!("{operator}{version}"));
            }
        }
    }
    None
}

fn match_signature<'a>(text: &'a str, lower: &str, signatures: &[&str]) -> Option<&'a str> {
    for &signature in signatures {
        if let Some(start) = lower.find(signature) {
            let end = start + signature.len();
            if signature == "需要 64 位 java" {
                let version = lower[end..].strip_prefix(' ').and_then(|suffix| {
                    let (version, _) = suffix.split_once('，')?;
                    (version.len() <= 3 && version.parse::<u16>().is_ok()).then_some(version)
                });
                if let Some(version) = version {
                    return text.get(start..end + 1 + version.len());
                }
            }
            // Keep only the recognized signature; complete log lines may contain launch tokens.
            return text.get(start..end);
        }
    }
    None
}

fn exit_code(error: &str) -> Option<String> {
    let code = error.trim().strip_prefix("exit code: ")?;
    let valid = if let Some(hex) = code.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).is_ok()
    } else {
        code.parse::<i32>().is_ok()
    };
    (code.len() <= 12 && valid).then(|| format!("退出代码 {code}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    const IRIS_CONFLICT: &str = "- Mod 'Sodium' (sodium) 0.9.4-beta.2+mc26.3 is incompatible with version 1.12.0 or earlier of mod 'Iris' (iris), yet a conflicting version is present: 1.11.7+mc26.3!";

    #[test]
    fn offers_both_sides_of_the_chinese_sodium_iris_conflict() {
        let diagnosis = diagnose(
            "exit code: 1",
            "更多信息：\n- 模组 ‘Sodium’ (sodium) 0.9.4-beta.2+mc26.3 与 模组 ‘Iris’ (iris) 的 1.12.0 及以下版本 不兼容，但已经安装了的版本是 1.11.7+mc26.3！",
        );
        assert_eq!(diagnosis.recovery, Recovery::Mods);
        assert_eq!(
            diagnosis.evidence.as_deref(),
            Some("sodium 0.9.4-beta.2+mc26.3 与 iris <=1.12.0 不兼容（已安装 1.11.7+mc26.3）")
        );
        assert_eq!(diagnosis.mod_repairs.len(), 1);
        assert_eq!(diagnosis.mod_repairs[0].id, "iris");
        assert_eq!(
            diagnosis.mod_repairs[0].requirements,
            [VersionRequirement {
                range: "<=1.12.0".into(),
                excluded: true
            }]
        );
        assert_eq!(diagnosis.mod_repair_alternative.len(), 1);
        assert_eq!(diagnosis.mod_repair_alternative[0].id, "sodium");
        assert_eq!(
            diagnosis.mod_repair_alternative[0].requirements,
            [VersionRequirement {
                range: "=0.9.4-beta.2+mc26.3".into(),
                excluded: true
            }]
        );
        let english = diagnose("exit code: 1", IRIS_CONFLICT);
        assert_eq!(english.mod_repairs, diagnosis.mod_repairs);
        assert_eq!(
            english.mod_repair_alternative,
            diagnosis.mod_repair_alternative
        );
    }

    #[test]
    fn prefers_the_mod_replacement_recommended_by_fabric() {
        for recommendation in [
            "- Replace mod 'Sodium' (sodium) 0.9.4-beta.2+mc26.3 (sodium.jar) with any version that is compatible with:",
            "- 将 模组 'Sodium' (sodium) 0.9.4-beta.2+mc26.3（sodium.jar） 替换为与这一模组兼容的 任意版本：",
        ] {
            let diagnosis = diagnose(
                "exit code: 1",
                &format!("{recommendation}\n{IRIS_CONFLICT}"),
            );
            assert_eq!(diagnosis.mod_repairs.len(), 1);
            assert_eq!(diagnosis.mod_repairs[0].id, "sodium");
            assert_eq!(
                diagnosis.mod_repairs[0].requirements,
                [
                    VersionRequirement {
                        range: "*".into(),
                        excluded: false
                    },
                    VersionRequirement {
                        range: "=0.9.4-beta.2+mc26.3".into(),
                        excluded: true
                    },
                ]
            );
            assert_eq!(diagnosis.mod_repair_alternative.len(), 1);
            assert_eq!(diagnosis.mod_repair_alternative[0].id, "iris");
        }
    }

    #[test]
    fn searches_other_versions_when_fabric_recommends_the_installed_version() {
        let diagnosis = diagnose(
            "exit code: 1",
            "[ERROR] Incompatible mods found!\n\
             找到了一种可能的解决方法，这样做可能会解决你的问题：\n\
             \t - 将 模组 'Sodium' (sodium) 0.9.4-beta.2+mc26.3 替换为与这一模组兼容的 0.9.4-beta.2+mc26.3 版本：\n\
             \t\t - iris 1.11.7+mc26.3\n\
             更多信息：\n\
             \t - 模组 'Sodium' (sodium) 0.9.4-beta.2+mc26.3 与 模组 'Iris' (iris) 的 1.12.0 及以下版本 不兼容，但已经安装了的版本是 1.11.7+mc26.3！",
        );
        assert_eq!(
            diagnosis.mod_repairs,
            [ModRepair {
                id: "sodium".into(),
                requirements: vec![VersionRequirement {
                    range: "=0.9.4-beta.2+mc26.3".into(),
                    excluded: true,
                }],
            }]
        );
        assert_eq!(
            diagnosis.mod_repair_alternative,
            [ModRepair {
                id: "iris".into(),
                requirements: vec![VersionRequirement {
                    range: "<=1.12.0".into(),
                    excluded: true,
                }],
            }]
        );
    }

    #[test]
    fn combines_compatible_ranges_and_exclusions_for_the_same_mod() {
        let diagnosis = diagnose(
            "exit code: 1",
            &format!(
                "{IRIS_CONFLICT}\n- Mod 'Example' (example) 1.0.0 requires any version between 1.12.0 (inclusive) and 1.13.0 (exclusive) or any 2.x version of mod 'Iris' (iris), but only the wrong version is present: 1.11.7+mc26.3!"
            ),
        );
        assert_eq!(diagnosis.mod_repairs.len(), 1);
        assert_eq!(diagnosis.mod_repairs[0].id, "iris");
        assert_eq!(
            diagnosis.mod_repairs[0].requirements,
            [
                VersionRequirement {
                    range: "<=1.12.0".into(),
                    excluded: true
                },
                VersionRequirement {
                    range: ">=1.12.0 <1.13.0 || 2.x".into(),
                    excluded: false
                },
            ]
        );
        assert_eq!(diagnosis.mod_repair_alternative.len(), 2);
    }

    #[test]
    fn keeps_generic_recovery_for_missing_mods_and_loader_requirements() {
        let diagnosis = diagnose(
            "exit code: 1",
            "Incompatible mods found!\n- Replace mod 'Example' (example) 1.0.0 with any version.\n- Mod 'Example' (example) 1.0.0 requires any version of example_api, which is missing!\n- Mod 'Example' (example) 1.0.0 requires version 0.19.0 or later of 'Fabric Loader' (fabricloader), but only the wrong version is present: 0.18.0!",
        );
        assert_eq!(diagnosis.recovery, Recovery::Mods);
        assert!(diagnosis.mod_repairs.is_empty());
        assert!(diagnosis.mod_repair_alternative.is_empty());
    }

    #[test]
    fn includes_required_java_version_and_reports_incompatible_bytecode() {
        let java = diagnose("需要 64 位 Java 21，请检查设置中的 Java 路径", "");
        assert_eq!(java.recovery, Recovery::Java);
        assert_eq!(java.evidence.as_deref(), Some("需要 64 位 Java 21"));
        assert_eq!(
            diagnose("exit code: 1", "java.lang.UnsupportedClassVersionError").recovery,
            Recovery::Java
        );
    }

    #[test]
    fn distinguishes_low_memory_from_heap_exhaustion() {
        let reserve = diagnose(
            "exit code: 1",
            "Could not reserve enough space for 4194304KB object heap",
        );
        let heap = diagnose(
            "exit code: 1",
            "java.lang.OutOfMemoryError: Java heap space",
        );
        assert_eq!(reserve.recovery, Recovery::Memory);
        assert_eq!(heap.recovery, Recovery::Memory);
        assert_ne!(reserve.steps, heap.steps);
    }

    #[test]
    fn prefers_mod_conflict_over_secondary_jar_error() {
        let diagnosis = diagnose(
            "exit code: 1",
            "Zip END header not found\nIncompatible mods found!",
        );
        assert_eq!(diagnosis.recovery, Recovery::Mods);
        assert_eq!(
            diagnosis.evidence.as_deref(),
            Some("Incompatible mods found")
        );
    }

    #[test]
    fn distinguishes_network_from_expired_account() {
        assert_eq!(
            diagnose("无法完成微软登录: connection timed out", "").recovery,
            Recovery::Retry
        );
        assert_eq!(
            diagnose("微软登录会话已失效，请重新登录", "").recovery,
            Recovery::Account
        );
    }

    #[test]
    fn prompts_for_an_account_or_a_directory_when_one_is_missing() {
        assert_eq!(
            diagnose("请先登录 Minecraft 正版账号或选择离线账号", "").title,
            "缺少可用的游戏账号"
        );
        assert_eq!(
            diagnose("无法找到游戏目录", "").recovery,
            Recovery::Directory
        );
    }

    #[test]
    fn keeps_raw_launch_arguments_and_tokens_out_of_evidence() {
        let diagnose = diagnose(
            "exit code: 1",
            "UnsupportedClassVersionError --accessToken secret",
        );
        assert_eq!(
            diagnose.evidence.as_deref(),
            Some("UnsupportedClassVersionError")
        );
        assert_eq!(
            super::diagnose("exit code: 0xc0000005", "")
                .evidence
                .as_deref(),
            Some("退出代码 0xc0000005")
        );
        assert_eq!(
            super::diagnose("unrecognized error containing access_token=secret", "").evidence,
            None
        );
    }
}
