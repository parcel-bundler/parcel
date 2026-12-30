use parcel_core::{Asset, BundleBehavior, DiagnosticList, FileContent, PluginContext, Transformer};

pub struct RawTransformer(pub BundleBehavior);

impl Transformer for RawTransformer {
  fn transform(&self, mut asset: Asset, _ctx: &PluginContext) -> Result<Asset, DiagnosticList> {
    // The url: and inline pipelines can also wrap transformed assets, e.g. JavaScript,
    // which already chose their target. Only switch files being copied verbatim.
    if asset.content.downcast_ref::<FileContent>().is_some() && asset.dependencies.is_empty() {
      asset.target = asset.target.for_static();
    }
    asset.bundle_behavior = self.0;
    Ok(asset)
  }
}
