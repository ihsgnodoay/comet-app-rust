//! 分栏树。叶子是窗格，分支是水平或垂直分割。关掉窗格不会关掉会话。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDirection {
    Left,
    Right,
    Up,
    Down,
}

impl SplitDirection {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Horizontal,
            Self::Up | Self::Down => Axis::Vertical,
        }
    }

    pub fn before(self) -> bool {
        matches!(self, Self::Left | Self::Up)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Layout {
    Pane { id: u64, session_id: Option<String> },
    Split { axis: Axis, children: Vec<Layout> },
}

enum Edit {
    Split {
        direction: SplitDirection,
        new_id: u64,
        session_id: String,
    },
    SetSession { session_id: Option<String> },
}

impl Layout {
    pub fn pane(id: u64, session_id: Option<String>) -> Self {
        Self::Pane { id, session_id }
    }

    pub fn panes(&self) -> Vec<(u64, Option<String>)> {
        let mut out = Vec::new();
        self.walk(&mut out);
        out
    }

    pub fn session_of(&self, pane_id: u64) -> Option<Option<String>> {
        self.panes().into_iter().find(|(id, _)| *id == pane_id).map(|(_, session)| session)
    }

    pub fn pane_of_session(&self, session_id: &str) -> Option<u64> {
        self.panes()
            .into_iter()
            .find(|(_, session)| session.as_deref() == Some(session_id))
            .map(|(id, _)| id)
    }

    pub fn split(&self, source_id: u64, direction: SplitDirection, new_id: u64, session_id: &str) -> Self {
        self.edit(source_id, &Edit::Split {
            direction,
            new_id,
            session_id: session_id.to_string(),
        })
    }

    pub fn close_pane(&self, pane_id: u64) -> Option<Self> {
        if self.panes().len() <= 1 {
            return Some(self.clone());
        }
        self.remove(pane_id)
    }

    pub fn set_session(&self, pane_id: u64, session_id: Option<String>) -> Self {
        self.edit(pane_id, &Edit::SetSession { session_id })
    }

    fn walk(&self, out: &mut Vec<(u64, Option<String>)>) {
        match self {
            Self::Pane { id, session_id } => out.push((*id, session_id.clone())),
            Self::Split { children, .. } => {
                for child in children {
                    child.walk(out);
                }
            }
        }
    }

    fn edit(&self, pane_id: u64, edit: &Edit) -> Self {
        match self {
            Self::Pane { id, session_id } if *id == pane_id => match edit {
                Edit::SetSession { session_id } => Self::Pane {
                    id: *id,
                    session_id: session_id.clone(),
                },
                Edit::Split { direction, new_id, session_id: next } => {
                    let created = Layout::Pane {
                        id: *new_id,
                        session_id: Some(next.clone()),
                    };
                    let current = Layout::Pane {
                        id: *id,
                        session_id: session_id.clone(),
                    };
                    let children = if direction.before() {
                        vec![created, current]
                    } else {
                        vec![current, created]
                    };
                    Layout::Split {
                        axis: direction.axis(),
                        children,
                    }
                }
            },
            Self::Pane { .. } => self.clone(),
            Self::Split { axis, children } => Self::Split {
                axis: *axis,
                children: children.iter().map(|child| child.edit(pane_id, edit)).collect(),
            },
        }
    }

    fn remove(&self, pane_id: u64) -> Option<Self> {
        match self {
            Self::Pane { id, .. } if *id == pane_id => None,
            Self::Pane { .. } => Some(self.clone()),
            Self::Split { axis, children } => {
                let children: Vec<Layout> = children.iter().filter_map(|child| child.remove(pane_id)).collect();
                match children.len() {
                    0 => None,
                    1 => Some(children.into_iter().next().unwrap()),
                    _ => Some(Self::Split { axis: *axis, children }),
                }
            }
        }
    }
}
