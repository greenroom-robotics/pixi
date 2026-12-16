//! The distro mutex every recipe requires in host and run.
//!
//! The mutex version is never chosen here. A build pinned to a cohort names it
//! with the `ros2_distro_mutex` variant; any other build takes the version the
//! solve picks. Where the distro has a pins package, that build's host solve
//! also requires it.

use std::collections::HashSet;

use rattler_build_jinja::JinjaTemplate;
use rattler_build_recipe::stage0::{Item, SingleOutputRecipe, Value};
use rattler_build_types::NormalizedKey;

use crate::distro::Distro;

const VARIANT_KEY: &str = "ros2_distro_mutex";
const PINS_PACKAGE: &str = "gr-ros-pins";

/// The distro-mutex versions a build accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MutexPin {
    /// Any version: the solve, or the lockfile, picks it.
    Unpinned,
    /// Only the cohort the `ros2_distro_mutex` variant names.
    Cohort,
}

impl MutexPin {
    pub fn from_variant_names(variants: &HashSet<NormalizedKey>) -> Self {
        if variants.contains(&NormalizedKey::from(VARIANT_KEY)) {
            Self::Cohort
        } else {
            Self::Unpinned
        }
    }

    /// Requires the distro's mutex in host and run, requires the distro's pins
    /// package in host when unpinned and the distro has one, and names the build
    /// `<distro>_h<hash>_<build_number>`.
    pub fn apply_to(self, distro: &Distro, recipe: &mut SingleOutputRecipe) -> miette::Result<()> {
        let spec = Item::Value(self.mutex_spec(distro)?);
        recipe.requirements.host.push(spec.clone());
        recipe.requirements.run.push(spec);
        if let Some(pins) = self.pins_spec(distro)? {
            recipe.requirements.host.push(Item::Value(pins));
        }
        recipe.build.string = Some(build_string(distro)?);
        Ok(())
    }

    fn mutex_spec<T>(self, distro: &Distro) -> miette::Result<Value<T>> {
        let version = match self {
            Self::Unpinned => "*".to_string(),
            Self::Cohort => format!("${{{{ {VARIANT_KEY} }}}}.*"),
        };
        template(format!(
            "{} {version} {}_*",
            distro.version.mutex_package_name(),
            distro.name
        ))
    }

    fn pins_spec<T>(self, distro: &Distro) -> miette::Result<Option<Value<T>>> {
        match self {
            Self::Unpinned if distro.injected_names().has_pins_package() => {
                template(format!("{PINS_PACKAGE} * {}_*", distro.name)).map(Some)
            }
            Self::Unpinned | Self::Cohort => Ok(None),
        }
    }
}

fn build_string<T>(distro: &Distro) -> miette::Result<Value<T>> {
    template(format!(
        "{}_h${{{{ hash }}}}_${{{{ build_number }}}}",
        distro.name
    ))
}

fn template<T>(source: String) -> miette::Result<Value<T>> {
    let template = JinjaTemplate::new(source).map_err(miette::Error::msg)?;
    Ok(Value::new_template(template, None))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use pixi_build_backend::intermediate_backend::IntermediateBackendInstantiator;
    use pixi_build_backend::protocol::ProtocolInstantiator;
    use pixi_build_backend::tools::BackendIdentifier;
    use pixi_build_types::procedures::conda_outputs::{
        CondaOutput, CondaOutputDependencies, CondaOutputsParams,
    };
    use pixi_build_types::procedures::initialize::InitializeParams;
    use pixi_build_types::{PackageSpec, VariantValue};
    use rattler_build_core::console_utils::LoggingOutputHandler;
    use rattler_conda_types::Subdir;
    use serde_json::json;

    use super::*;
    use crate::RosGenerator;

    /// The output `conda/outputs` reports to pixi for the package in `source`.
    async fn conda_output(
        source: &Path,
        configuration: serde_json::Value,
        mutex_variant: Option<&str>,
    ) -> CondaOutput {
        let (protocol, _) = IntermediateBackendInstantiator::<RosGenerator>::new(
            BackendIdentifier::new("pixi-build-ros-gr", "0.0.0"),
            LoggingOutputHandler::default(),
            Arc::default(),
        )
        .initialize(InitializeParams {
            workspace_directory: None,
            checkout_root: None,
            source_directory: Some(source.to_path_buf()),
            manifest_path: source.join("pixi.toml"),
            project_model: Some(
                serde_json::from_value(json!({ "name": "pkg", "version": "0.1.0" })).unwrap(),
            ),
            configuration: Some(configuration),
            target_configuration: None,
            cache_directory: None,
            workspace_scratch_directory: None,
        })
        .await
        .unwrap();

        let variant_configuration = mutex_variant.map(|version| {
            BTreeMap::from([(VARIANT_KEY.to_string(), vec![VariantValue::from(version)])])
        });
        protocol
            .conda_outputs(CondaOutputsParams {
                channels: vec![],
                host_platform: Subdir::Linux64,
                build_platform: Subdir::Linux64,
                variant_configuration,
                variant_files: None,
                work_directory: source.to_path_buf(),
            })
            .await
            .unwrap()
            .outputs
            .remove(0)
    }

    /// The `name version build` of each dependency whose name `is_wanted`.
    fn spec_lines(
        dependencies: &CondaOutputDependencies,
        is_wanted: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        dependencies
            .depends
            .iter()
            .filter_map(|dependency| match &dependency.spec {
                PackageSpec::Binary(spec) if is_wanted(dependency.name.as_str()) => Some(format!(
                    "{} {} {}",
                    dependency.name.as_str(),
                    spec.version.as_ref().unwrap(),
                    spec.build.as_ref().unwrap()
                )),
                _ => None,
            })
            .collect()
    }

    /// The build string (hash masked), mutex variant and mutex specs of an output.
    fn mutex_view(output: &CondaOutput) -> serde_json::Value {
        let mutex_specs = |dependencies: &CondaOutputDependencies| {
            spec_lines(dependencies, |name| name.ends_with("distro-mutex"))
        };
        let hash = regex::Regex::new(r"_h[0-9a-f]{7}_").unwrap();
        json!({
            "build": hash.replace(output.metadata.build.as_str(), "_h[hash]_"),
            "variant": output.metadata.variant.get(VARIANT_KEY).map(ToString::to_string),
            "host": mutex_specs(output.host_dependencies.as_ref().unwrap()),
            "run": mutex_specs(&output.run_dependencies),
        })
    }

    /// The pins specs in the host and run dependencies of an output.
    fn pins_view(output: &CondaOutput) -> serde_json::Value {
        let pins_specs = |dependencies: &CondaOutputDependencies| {
            spec_lines(dependencies, |name| name == PINS_PACKAGE)
        };
        json!({
            "host": pins_specs(output.host_dependencies.as_ref().unwrap()),
            "run": pins_specs(&output.run_dependencies),
        })
    }

    fn pixi_native(distro: &str) -> serde_json::Value {
        json!({ "distro": distro, "build-type": "ament_cmake" })
    }

    fn pixi_native_kilted() -> serde_json::Value {
        pixi_native("kilted")
    }

    fn package_xml_source() -> tempfile::TempDir {
        let source = tempfile::tempdir().unwrap();
        let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("test_data/package_xmls/demo_nodes_cpp.xml");
        fs_err::copy(fixture, source.path().join("package.xml")).unwrap();
        source
    }

    #[tokio::test]
    async fn test_build_without_variant_takes_any_mutex_of_its_distro() {
        let source = tempfile::tempdir().unwrap();
        let output = conda_output(source.path(), pixi_native_kilted(), None).await;
        insta::assert_yaml_snapshot!(mutex_view(&output), @r#"
        build: "kilted_h[hash]_0"
        variant: ~
        host:
          - ros2-distro-mutex * kilted_*
        run:
          - ros2-distro-mutex * kilted_*
        "#);
    }

    #[tokio::test]
    async fn test_build_with_variant_is_pinned_to_its_cohort() {
        let source = tempfile::tempdir().unwrap();
        let output = conda_output(source.path(), pixi_native_kilted(), Some("0.18")).await;
        insta::assert_yaml_snapshot!(mutex_view(&output), @r#"
        build: "kilted_h[hash]_0"
        variant: "0.18"
        host:
          - ros2-distro-mutex 0.18.* kilted_*
        run:
          - ros2-distro-mutex 0.18.* kilted_*
        "#);
    }

    #[tokio::test]
    async fn test_package_xml_build_with_variant_is_pinned_to_its_cohort() {
        let source = package_xml_source();
        let output = conda_output(source.path(), json!({ "distro": "jazzy" }), Some("0.17")).await;
        insta::assert_yaml_snapshot!(mutex_view(&output), @r#"
        build: "jazzy_h[hash]_0"
        variant: "0.17"
        host:
          - ros2-distro-mutex 0.17.* jazzy_*
        run:
          - ros2-distro-mutex 0.17.* jazzy_*
        "#);
    }

    #[tokio::test]
    async fn test_unpinned_lyrical_build_requires_pins_in_host_only() {
        let source = tempfile::tempdir().unwrap();
        let output = conda_output(source.path(), pixi_native("lyrical"), None).await;
        insta::assert_yaml_snapshot!(pins_view(&output), @r#"
        host:
          - gr-ros-pins * lyrical_*
        run: []
        "#);
    }

    #[tokio::test]
    async fn test_unpinned_kilted_build_requires_no_pins() {
        let source = tempfile::tempdir().unwrap();
        let output = conda_output(source.path(), pixi_native_kilted(), None).await;
        insta::assert_yaml_snapshot!(pins_view(&output), @r#"
        host: []
        run: []
        "#);
    }

    #[tokio::test]
    async fn test_unpinned_package_xml_build_requires_no_pins() {
        let source = package_xml_source();
        let output = conda_output(source.path(), json!({ "distro": "jazzy" }), None).await;
        insta::assert_yaml_snapshot!(pins_view(&output), @r#"
        host: []
        run: []
        "#);
    }

    #[tokio::test]
    async fn test_cohort_pinned_build_requires_no_pins() {
        let source = tempfile::tempdir().unwrap();
        let output = conda_output(source.path(), pixi_native("lyrical"), Some("0.18")).await;
        insta::assert_yaml_snapshot!(pins_view(&output), @r#"
        host: []
        run: []
        "#);
    }
}
