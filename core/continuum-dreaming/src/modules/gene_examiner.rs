//! Installs the gene EXAMINER (`genome::examiner`) at boot: its receipts in the main data
//! store, its sitting on her own cognition (`cognition::eval::MindExamHost`), and this core
//! process as its boot. The examiner owns the triggers and the verdict; this module only
//! wires what it needs and starts it once.

use async_trait::async_trait;
use serde_json::Value;
use std::sync::{Arc, OnceLock};

use crate::commands::genome_exam_set::{GenomeExamSet, SetSitter};
use continuum_flow::dataflow::OwnerId;
use continuum_sage::component::{node, start, Running};
use crate::genome::examiner::set::SetExamReceipt;
use crate::genome::examiner::{ExamHost, Examiner, GeneExamReceipt};
use crate::genome::gene_trial::GeneTrials;
use crate::runtime::{CommandResult, ModuleConfig, ModuleContext, ModulePriority, ServiceModule};

#[derive(Default)]
pub struct GeneExaminerModule {
    sitter: Arc<OnceLock<Running<SetSitter>>>,
}

#[async_trait]
impl ServiceModule for GeneExaminerModule {
    fn config(&self) -> ModuleConfig {
        ModuleConfig {
            name: "gene-examiner",
            priority: ModulePriority::Background,
            command_prefixes: &["genome/exam-set"],
            event_subscriptions: &[],
            needs_dedicated_thread: false,
            max_concurrency: 0,
            tick_interval: None,
        }
    }

    async fn initialize(&self, ctx: &ModuleContext) -> Result<(), String> {
        let adapter = ctx.storage("the gene examiner")?.adapter("main").await?;
        let set_receipts = crate::orm::OrmStore::<SetExamReceipt>::new(Arc::clone(&adapter)).await.map_err(|e| e.to_string())?;
        let receipts = crate::orm::OrmStore::<GeneExamReceipt>::new(adapter).await.map_err(|e| e.to_string())?;
        let host: Arc<dyn ExamHost> = Arc::new(crate::cognition::eval::MindExamHost);
        let sitter = SetSitter::new(Arc::clone(&host), set_receipts);
        self.sitter.get_or_init(|| start(sitter, node(), OwnerId(uuid::Uuid::nil()), 0));
        let trials = GeneTrials::default_store().ok_or_else(|| "gene examiner: no home for the trial file".to_string())?;
        let examiner = Examiner::new(
            trials,
            receipts,
            host,
            crate::capacity::gossip::this_process_origin(),
        );
        Arc::new(examiner).start();
        continuum_base::probe!(
            class = "genome.examiner.started",
            "the gene examiner is serving: retention re-run now, then a pass per trial opened"
        );
        Ok(())
    }

    fn commands(&self) -> Vec<Arc<dyn crate::sdk_codegen::DynCommand>> {
        vec![Arc::new(GenomeExamSet { sitter: Arc::clone(&self.sitter) })]
    }

    async fn handle_command(&self, command: &str, _params: Value) -> Result<CommandResult, String> {
        Err(format!("gene-examiner handles no commands: {command}"))
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
