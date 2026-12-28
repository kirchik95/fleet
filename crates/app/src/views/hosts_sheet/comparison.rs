use crate::controller::{
    FleetController,
    comparison::{JobKey, Side},
};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::*;

#[derive(Clone)]
pub(crate) struct ComparisonForm {
    pub host: Entity<InputState>,
    pub job: Entity<InputState>,
    pub local: Entity<InputState>,
    pub host_b: Entity<InputState>,
    pub job_b: Entity<InputState>,
}

impl ComparisonForm {
    pub fn new(window: &mut Window, cx: &mut App) -> Self {
        Self {
            host: cx.new(|cx| InputState::new(window, cx).placeholder("forge")),
            job: cx.new(|cx| InputState::new(window, cx).placeholder("102435-api-a42d9281")),
            local: cx.new(|cx| InputState::new(window, cx).placeholder("150")),
            host_b: cx.new(|cx| InputState::new(window, cx).placeholder("studio")),
            job_b: cx.new(|cx| InputState::new(window, cx).placeholder("104020-api-b34278ee")),
        }
    }

    fn inputs(&self) -> [&Entity<InputState>; 5] {
        [
            &self.host,
            &self.job,
            &self.local,
            &self.host_b,
            &self.job_b,
        ]
    }

    pub fn subscribe<V: 'static>(
        &self,
        controller: &Entity<FleetController>,
        window: &mut Window,
        cx: &mut Context<V>,
    ) -> Vec<Subscription> {
        self.inputs()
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
        let [host, id, local, host_b, id_b] = self
            .inputs()
            .map(|input| input.read(cx).value().trim().to_owned());
        owner.update(cx, |ctrl, cx| {
            ctrl.compare_job(
                JobKey { host, id },
                JobKey {
                    host: host_b,
                    id: id_b,
                },
                local,
                cx,
            )
        });
    }

    pub fn fill(&self, host: &str, job: &str, local: &str, window: &mut Window, cx: &mut App) {
        self.fill_worker(Side::A, host, job, window, cx);
        self.fill_worker(Side::B, "", "", window, cx);
        self.local.update(cx, |input, cx| {
            input.set_value(local.to_owned(), window, cx)
        });
    }

    pub fn fill_worker(
        &self,
        side: Side,
        host: &str,
        job: &str,
        window: &mut Window,
        cx: &mut App,
    ) {
        let [machine, id] = match side {
            Side::A => [&self.host, &self.job],
            Side::B => [&self.host_b, &self.job_b],
        };
        for (field, value) in [(machine, host), (id, job)] {
            field.update(cx, |input, cx| {
                input.set_value(value.to_owned(), window, cx)
            });
        }
    }
}
