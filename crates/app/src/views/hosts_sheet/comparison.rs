use crate::controller::FleetController;
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

#[derive(Clone)]
pub(crate) struct ComparisonForm {
    pub host: Entity<InputState>,
    pub job: Entity<InputState>,
    pub local: Entity<InputState>,
}

impl ComparisonForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            host: cx.new(|cx| InputState::new(window, cx).placeholder("forge")),
            job: cx.new(|cx| InputState::new(window, cx).placeholder("102435-api-a42d9281")),
            local: cx.new(|cx| InputState::new(window, cx).placeholder("150")),
        }
    }

    pub fn subscribe<V: 'static>(
        &self,
        controller: &Entity<FleetController>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Vec<Subscription> {
        [&self.host, &self.job, &self.local]
            .into_iter()
            .map(|field| {
                let form = self.clone();
                let owner = controller.clone();
                cx.subscribe_in(
                    field,
                    window,
                    move |_, _, event: &InputEvent, _, cx| match event {
                        InputEvent::PressEnter { .. } => form.submit(&owner, cx),
                        InputEvent::Change => {
                            owner.update(cx, |c, cx| {
                                c.stats.comparison.clear();
                                cx.notify();
                            });
                        }
                        _ => {}
                    },
                )
            })
            .collect()
    }

    pub fn submit(&self, owner: &Entity<FleetController>, cx: &mut App) {
        let [host, job, local] = [&self.host, &self.job, &self.local]
            .map(|input| input.read(cx).value().trim().to_owned());
        owner.update(cx, |ctrl, cx| ctrl.compare_job(host, job, local, cx));
    }

    pub fn fill(&self, host: &str, job: &str, local: &str, window: &mut Window, cx: &mut App) {
        for (field, value) in [(&self.host, host), (&self.job, job), (&self.local, local)] {
            field.update(cx, |input, cx| {
                input.set_value(value.to_owned(), window, cx)
            });
        }
    }
}
