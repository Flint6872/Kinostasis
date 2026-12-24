pub trait BackgroundRunner: Send + Sync {
    fn spawn(&self, task: Box<dyn FnOnce() + Send + 'static>);
}

#[derive(Debug, Default, Clone, Copy)]
pub struct InlineRunner;

impl BackgroundRunner for InlineRunner {
    fn spawn(&self, task: Box<dyn FnOnce() + Send + 'static>) {
        task();
    }
}
