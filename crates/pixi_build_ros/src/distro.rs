//! ROS distribution metadata.
//!
//! Maps a ROS distribution name to the ROS version it belongs to. That version
//! selects the distro mutex package, the `ROS_VERSION` build environment
//! variable, and whether `ros_workspace` is added as a build dependency.

/// The ROS 1 distributions.
///
/// ROS 1 reached end-of-life with noetic (EOSL May 2025), so this list is
/// closed and any distribution outside it is ROS 2.
///
/// Upstream `index-v4.yaml` only lists `groovy` onward; the earlier names are
/// included so the list covers every ROS 1 release.
const ROS1_DISTROS: &[&str] = &[
    "boxturtle",
    "cturtle",
    "diamondback",
    "electric",
    "fuerte",
    "groovy",
    "hydro",
    "indigo",
    "jade",
    "kinetic",
    "lunar",
    "melodic",
    "noetic",
];

/// The major ROS version a distribution belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RosVersion {
    Ros1,
    Ros2,
}

impl RosVersion {
    /// The version the given distribution belongs to.
    fn for_distro(name: &str) -> Self {
        if ROS1_DISTROS.contains(&name) {
            Self::Ros1
        } else {
            Self::Ros2
        }
    }

    /// The mutex package that pins a build to a single ROS distribution.
    pub fn mutex_package_name(self) -> &'static str {
        match self {
            Self::Ros1 => "ros-distro-mutex",
            Self::Ros2 => "ros2-distro-mutex",
        }
    }

    /// The value of the `ROS_VERSION` environment variable.
    pub fn as_env_value(self) -> &'static str {
        match self {
            Self::Ros1 => "1",
            Self::Ros2 => "2",
        }
    }
}

/// A ROS distribution and the ROS version it belongs to.
#[derive(Debug, Clone)]
pub struct Distro {
    pub name: String,
    pub version: RosVersion,
}

impl Distro {
    /// The distribution with the given name.
    ///
    /// The name is lowercased and stripped of surrounding whitespace, matching
    /// the normalization conda applies to the package names derived from it.
    pub fn new(name: impl Into<String>) -> Self {
        let name = name.into().trim().to_lowercase();
        let version = RosVersion::for_distro(&name);
        Self { name, version }
    }
}

/// How the backend names the ROS packages it adds to a recipe by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InjectedNames(Scheme);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Scheme {
    Neutral,
    DistroPrefixed(String),
}

impl InjectedNames {
    /// The conda name of the ROS package `name`.
    pub fn package(&self, name: &str) -> String {
        match &self.0 {
            Scheme::Neutral => format!("ros2-{name}"),
            Scheme::DistroPrefixed(distro) => format!("ros-{distro}-{name}"),
        }
    }

    /// Whether a `gr-ros-pins` package is published for the distribution.
    pub fn has_pins_package(&self) -> bool {
        matches!(self.0, Scheme::Neutral)
    }
}

impl From<Ros2Distro> for InjectedNames {
    fn from(distro: Ros2Distro) -> Self {
        match distro {
            Ros2Distro::Lyrical => Self(Scheme::Neutral),
            Ros2Distro::Kilted => Self(Scheme::DistroPrefixed(distro.name().to_string())),
        }
    }
}

impl Distro {
    /// The naming of the ROS packages the backend injects for this distribution.
    pub fn injected_names(&self) -> InjectedNames {
        match self.name.parse::<Ros2Distro>() {
            Ok(distro) => distro.into(),
            Err(_) => InjectedNames(Scheme::DistroPrefixed(self.name.clone())),
        }
    }
}

/// The ROS 2 distributions a pixi-native package builds for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ros2Distro {
    Kilted,
    Lyrical,
}

impl Ros2Distro {
    const ALL: [Self; 2] = [Self::Kilted, Self::Lyrical];

    fn name(self) -> &'static str {
        match self {
            Self::Kilted => "kilted",
            Self::Lyrical => "lyrical",
        }
    }
}

impl std::fmt::Display for Ros2Distro {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Debug, thiserror::Error, miette::Diagnostic)]
#[error(
    "unsupported ros distro '{distro}', expected one of {}",
    supported_distros()
)]
pub struct UnsupportedDistro {
    distro: String,
}

fn supported_distros() -> String {
    Ros2Distro::ALL.map(Ros2Distro::name).join(", ")
}

impl std::str::FromStr for Ros2Distro {
    type Err = UnsupportedDistro;

    fn from_str(name: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|distro| distro.name() == name)
            .ok_or_else(|| UnsupportedDistro {
                distro: name.to_string(),
            })
    }
}

impl From<Ros2Distro> for Distro {
    fn from(distro: Ros2Distro) -> Self {
        Self {
            name: distro.name().to_string(),
            version: RosVersion::Ros2,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ros1_distro() {
        let distro = Distro::new("noetic");
        assert_eq!(distro.name, "noetic");
        assert_eq!(distro.version, RosVersion::Ros1);
    }

    #[test]
    fn test_ros2_distro() {
        assert_eq!(Distro::new("jazzy").version, RosVersion::Ros2);
        assert_eq!(Distro::new("rolling").version, RosVersion::Ros2);
    }

    #[test]
    fn test_every_ros1_distro_is_recognized() {
        for name in ROS1_DISTROS {
            assert_eq!(Distro::new(*name).version, RosVersion::Ros1, "{name}");
        }
    }

    /// Distributions released after this code was written are ROS 2, so they
    /// need no changes here.
    #[test]
    fn test_distro_postdating_this_code_is_ros2() {
        assert_eq!(Distro::new("lyrical").version, RosVersion::Ros2);
    }

    /// Conda lowercases the package names derived from the distro, so the
    /// classification has to agree with that rather than with what was typed.
    #[test]
    fn test_name_is_normalized() {
        let distro = Distro::new("  Noetic  ");
        assert_eq!(distro.name, "noetic");
        assert_eq!(distro.version, RosVersion::Ros1);

        assert_eq!(Distro::new("JAZZY").name, "jazzy");
    }

    #[test]
    fn test_unknown_distro_is_ros2() {
        assert_eq!(Distro::new("not-a-distro").version, RosVersion::Ros2);
    }

    #[test]
    fn test_mutex_package_name() {
        assert_eq!(RosVersion::Ros1.mutex_package_name(), "ros-distro-mutex");
        assert_eq!(RosVersion::Ros2.mutex_package_name(), "ros2-distro-mutex");
    }

    #[test]
    fn test_ros2_distro_round_trips_through_its_name() {
        for distro in Ros2Distro::ALL {
            assert_eq!(distro.to_string().parse::<Ros2Distro>().unwrap(), distro);
        }
    }

    #[test]
    fn test_lyrical_injected_names_are_distro_neutral() {
        let names = InjectedNames::from(Ros2Distro::Lyrical);
        assert_eq!(names.package("rcl"), "ros2-rcl");
        assert_eq!(Distro::new("lyrical").injected_names(), names);
    }

    #[test]
    fn test_other_distros_inject_distro_prefixed_names() {
        let kilted = InjectedNames::from(Ros2Distro::Kilted);
        assert_eq!(kilted.package("rcl"), "ros-kilted-rcl");
        assert_eq!(Distro::new("kilted").injected_names(), kilted);
        assert_eq!(
            Distro::new("jazzy").injected_names().package("rcl"),
            "ros-jazzy-rcl"
        );
    }

    #[test]
    fn test_env_value() {
        assert_eq!(RosVersion::Ros1.as_env_value(), "1");
        assert_eq!(RosVersion::Ros2.as_env_value(), "2");
    }
}
