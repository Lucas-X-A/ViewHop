use gtk::glib;
use gtk::prelude::*;
use gtk::subclass::prelude::*;
use std::cell::Cell;

const DEFAULT_MAX_WIDTH: i32 = 660;
const ROW_COLUMN_SPACING: i32 = 12;
const ROW_STACK_SPACING: i32 = 8;
const ROW_MIN_LEAD_WIDTH: i32 = 180;

fn visible_children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
    let mut children = Vec::new();
    let mut child = widget.first_child();
    while let Some(item) = child {
        if item.should_layout() {
            children.push(item.clone());
        }
        child = item.next_sibling();
    }
    children
}

mod clamp_imp {
    use super::*;

    pub struct ClampLayout {
        pub(super) max_width: Cell<i32>,
    }

    impl Default for ClampLayout {
        fn default() -> Self {
            Self {
                max_width: Cell::new(DEFAULT_MAX_WIDTH),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ClampLayout {
        const NAME: &'static str = "ViewHopClampLayout";
        type Type = super::ClampLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ClampLayout {}

    impl LayoutManagerImpl for ClampLayout {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let Some(child) = visible_children(widget).into_iter().next() else {
                return (0, 0, -1, -1);
            };
            let max_width = self.max_width.get().max(1);
            match orientation {
                gtk::Orientation::Horizontal => {
                    let (min, nat, _, _) = child.measure(gtk::Orientation::Horizontal, for_size);
                    (min, nat.min(max_width).max(min), -1, -1)
                }
                gtk::Orientation::Vertical => {
                    let constrained = if for_size >= 0 {
                        let (min_w, _, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
                        for_size.min(max_width.max(min_w))
                    } else {
                        -1
                    };
                    child.measure(gtk::Orientation::Vertical, constrained)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let Some(child) = visible_children(widget).into_iter().next() else {
                return;
            };
            let (min_w, _, _, _) = child.measure(gtk::Orientation::Horizontal, -1);
            let max_width = self.max_width.get().max(min_w);
            let child_width = width.min(max_width).max(min_w.min(width));
            let offset_x = ((width - child_width) / 2).max(0);
            let transform = if offset_x > 0 {
                Some(
                    gtk::gsk::Transform::new()
                        .translate(&gtk::graphene::Point::new(offset_x as f32, 0.0)),
                )
            } else {
                None
            };
            child.allocate(child_width, height, baseline, transform);
        }
    }
}

glib::wrapper! {
    /// Centers a single child up to a maximum width while shrinking fluidly on narrow windows.
    pub struct ClampLayout(ObjectSubclass<clamp_imp::ClampLayout>)
        @extends gtk::LayoutManager;
}

impl ClampLayout {
    #[must_use]
    pub fn new(max_width: i32) -> Self {
        let layout: Self = glib::Object::new();
        layout.imp().max_width.set(max_width.max(1));
        layout
    }
}

mod responsive_row_imp {
    use super::*;

    pub struct ResponsiveRow {
        pub(super) min_lead_width: Cell<i32>,
    }

    impl Default for ResponsiveRow {
        fn default() -> Self {
            Self {
                min_lead_width: Cell::new(ROW_MIN_LEAD_WIDTH),
            }
        }
    }

    #[glib::object_subclass]
    impl ObjectSubclass for ResponsiveRow {
        const NAME: &'static str = "ViewHopResponsiveRow";
        type Type = super::ResponsiveRow;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ResponsiveRow {}

    impl ResponsiveRow {
        fn side_by_side(&self, width: i32, lead_min_w: i32, trail_nat_w: i32) -> bool {
            let desired_lead = lead_min_w.max(self.min_lead_width.get());
            width
                >= desired_lead
                    .saturating_add(ROW_COLUMN_SPACING)
                    .saturating_add(trail_nat_w)
        }
    }

    impl LayoutManagerImpl for ResponsiveRow {
        fn request_mode(&self, _widget: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let children = visible_children(widget);
            match children.as_slice() {
                [] => (0, 0, -1, -1),
                [only] => only.measure(orientation, for_size),
                [lead, trail, ..] => {
                    let (lead_min_w, lead_nat_w, _, _) =
                        lead.measure(gtk::Orientation::Horizontal, -1);
                    let (trail_min_w, trail_nat_w, _, _) =
                        trail.measure(gtk::Orientation::Horizontal, -1);
                    match orientation {
                        gtk::Orientation::Horizontal => {
                            let min_w = lead_min_w.max(trail_min_w);
                            let nat_w = lead_nat_w
                                .saturating_add(ROW_COLUMN_SPACING)
                                .saturating_add(trail_nat_w);
                            (min_w, nat_w.max(min_w), -1, -1)
                        }
                        gtk::Orientation::Vertical => {
                            if for_size < 0 {
                                let (l_min_h, l_nat_h, _, _) =
                                    lead.measure(gtk::Orientation::Vertical, -1);
                                let (t_min_h, t_nat_h, _, _) =
                                    trail.measure(gtk::Orientation::Vertical, -1);
                                return (l_min_h.max(t_min_h), l_nat_h.max(t_nat_h), -1, -1);
                            }
                            if self.side_by_side(for_size, lead_min_w, trail_nat_w) {
                                let trail_w = trail_nat_w
                                    .min((for_size - lead_min_w - ROW_COLUMN_SPACING).max(0))
                                    .max(trail_min_w);
                                let lead_w =
                                    (for_size - trail_w - ROW_COLUMN_SPACING).max(lead_min_w);
                                let (l_min_h, l_nat_h, _, _) =
                                    lead.measure(gtk::Orientation::Vertical, lead_w);
                                let (t_min_h, t_nat_h, _, _) =
                                    trail.measure(gtk::Orientation::Vertical, trail_w);
                                (l_min_h.max(t_min_h), l_nat_h.max(t_nat_h), -1, -1)
                            } else {
                                let lead_w = for_size.max(lead_min_w);
                                let trail_w =
                                    trail_nat_w.min(for_size).max(trail_min_w.min(for_size));
                                let (l_min_h, l_nat_h, _, _) =
                                    lead.measure(gtk::Orientation::Vertical, lead_w);
                                let (t_min_h, t_nat_h, _, _) =
                                    trail.measure(gtk::Orientation::Vertical, trail_w);
                                (
                                    l_min_h
                                        .saturating_add(ROW_STACK_SPACING)
                                        .saturating_add(t_min_h),
                                    l_nat_h
                                        .saturating_add(ROW_STACK_SPACING)
                                        .saturating_add(t_nat_h),
                                    -1,
                                    -1,
                                )
                            }
                        }
                        _ => (0, 0, -1, -1),
                    }
                }
            }
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, baseline: i32) {
            let children = visible_children(widget);
            match children.as_slice() {
                [] => {}
                [only] => only.allocate(width, height, baseline, None),
                [lead, trail, ..] => {
                    let (lead_min_w, _, _, _) = lead.measure(gtk::Orientation::Horizontal, -1);
                    let (trail_min_w, trail_nat_w, _, _) =
                        trail.measure(gtk::Orientation::Horizontal, -1);
                    let rtl = widget.direction() == gtk::TextDirection::Rtl;
                    if self.side_by_side(width, lead_min_w, trail_nat_w) {
                        let trail_w = trail_nat_w
                            .min((width - lead_min_w - ROW_COLUMN_SPACING).max(0))
                            .max(trail_min_w);
                        let lead_w = (width - trail_w - ROW_COLUMN_SPACING).max(lead_min_w);
                        let (l_min_h, l_nat_h, _, _) =
                            lead.measure(gtk::Orientation::Vertical, lead_w);
                        let (t_min_h, t_nat_h, _, _) =
                            trail.measure(gtk::Orientation::Vertical, trail_w);
                        let lead_h = l_nat_h.min(height).max(l_min_h.min(height));
                        let trail_h = t_nat_h.min(height).max(t_min_h.min(height));
                        let lead_y = ((height - lead_h) / 2).max(0);
                        let trail_y = ((height - trail_h) / 2).max(0);
                        let (lead_x, trail_x) = if rtl {
                            ((width - lead_w).max(0), 0)
                        } else {
                            (0, (width - trail_w).max(0))
                        };
                        let lead_tf = gtk::gsk::Transform::new()
                            .translate(&gtk::graphene::Point::new(lead_x as f32, lead_y as f32));
                        let trail_tf = gtk::gsk::Transform::new()
                            .translate(&gtk::graphene::Point::new(trail_x as f32, trail_y as f32));
                        lead.allocate(lead_w, lead_h, -1, Some(lead_tf));
                        trail.allocate(trail_w, trail_h, -1, Some(trail_tf));
                    } else {
                        let lead_w = width.max(lead_min_w.min(width));
                        let trail_w = trail_nat_w.min(width).max(trail_min_w.min(width));
                        let (l_min_h, l_nat_h, _, _) =
                            lead.measure(gtk::Orientation::Vertical, lead_w);
                        let (t_min_h, t_nat_h, _, _) =
                            trail.measure(gtk::Orientation::Vertical, trail_w);
                        let available_for_lead =
                            (height - ROW_STACK_SPACING - t_min_h).max(l_min_h.min(height));
                        let lead_h = l_nat_h.min(available_for_lead).max(l_min_h.min(height));
                        let trail_y = (lead_h + ROW_STACK_SPACING).min(height);
                        let trail_h = t_nat_h
                            .min((height - trail_y).max(0))
                            .max(t_min_h.min((height - trail_y).max(0)));
                        let trail_x = if rtl { (width - trail_w).max(0) } else { 0 };
                        lead.allocate(lead_w, lead_h, -1, None);
                        let trail_tf = gtk::gsk::Transform::new()
                            .translate(&gtk::graphene::Point::new(trail_x as f32, trail_y as f32));
                        trail.allocate(trail_w, trail_h, -1, Some(trail_tf));
                    }
                }
            }
        }
    }
}

glib::wrapper! {
    /// Places a leading and trailing widget side-by-side when space allows,
    /// stacking the trailing control cleanly underneath on narrow widths or large text.
    pub struct ResponsiveRow(ObjectSubclass<responsive_row_imp::ResponsiveRow>)
        @extends gtk::LayoutManager;
}

impl ResponsiveRow {
    #[must_use]
    pub fn new(min_lead_width: i32) -> Self {
        let layout: Self = glib::Object::new();
        layout.imp().min_lead_width.set(min_lead_width.max(1));
        layout
    }
}
