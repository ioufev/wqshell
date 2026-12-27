use super::*;

pub(crate) fn ubuntu_host_icon(style: HostMark, size: Pixels, cx: &App) -> Div {
    use HostMark::*;
    let orange = if cx.theme().is_dark() {
        0xff7545
    } else {
        0xe95420
    };
    let mut badge = h_flex()
        .size(size)
        .flex_none()
        .justify_center()
        .items_center();
    if matches!(style, Classic | Heritage) {
        let (side, colors) = if style == Classic {
            badge = badge.rounded(size * 0.5).bg(rgb(0xdd4814));
            (px((size.as_f32() * 0.78).round()), [0xffffff; 3])
        } else {
            (size, [0xffb515, 0xf35b13, 0xd82c28])
        };
        // Independent vector layers keep the three people and their gaps aligned.
        let sectors = [
            include_bytes!("../../assets/host-icons/ubuntu-sector-180.svg").as_slice(),
            include_bytes!("../../assets/host-icons/ubuntu-sector-300.svg").as_slice(),
            include_bytes!("../../assets/host-icons/ubuntu-sector-60.svg").as_slice(),
        ];
        return badge.child(div().relative().size(side).children(
            sectors.into_iter().zip(colors).map(|(art, color)| {
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(side)
                    .child(Icon::default().data(art).size(side).text_color(rgb(color)))
            }),
        ));
    }
    let (scale, foreground) = match style {
        Mark => (1., orange),
        Soft => {
            badge = badge.rounded(size * 0.5).bg(rgb(orange).opacity(0.15));
            (0.8, orange)
        }
        Square | Circle => {
            let square = style == Square;
            badge = badge
                .rounded(size * if square { 0.25 } else { 0.5 })
                .bg(rgb(0xe95420));
            (if square { 11. / 16. } else { 0.74 }, 0xffffff)
        }
        _ => unreachable!(),
    };
    let art = if style == Square {
        include_bytes!("../../assets/host-icons/ubuntu-mono.svg").as_slice()
    } else {
        include_bytes!("../../assets/host-icons/ubuntu.svg").as_slice()
    };
    badge.child(
        Icon::default()
            .data(art)
            .size(px((size.as_f32() * scale).round()))
            .text_color(rgb(foreground)),
    )
}
