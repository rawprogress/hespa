use super::*;

#[derive(Debug, Subcommand)]
pub enum RoomAction {
    List,
    Create {
        name: String,
        #[arg(long, value_delimiter = ',')]
        bots: Vec<String>,
    },
    Send {
        room: String,
        message: String,
    },
}

pub async fn run_room_command(url: &str, action: RoomAction) -> Result<()> {
    let mut ws = connect_and_hello(url).await?;
    match action {
        RoomAction::List => {
            send_frame(&mut ws, &ClientFrame::ListRooms).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Rooms { rooms } => {
                    if rooms.is_empty() {
                        println!("No War-Rooms created yet.");
                    } else {
                        for r in rooms {
                            println!("{} {:<18} ({} bots)", r.id, r.name, r.bot_ids.len());
                        }
                    }
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        RoomAction::Create { name, bots } => {
            send_frame(&mut ws, &ClientFrame::ListBots).await?;
            let all_bots = match recv_frame(&mut ws).await? {
                ServerFrame::Bots { bots } => bots,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let mut bot_ids = Vec::new();
            for bname in bots {
                let found = all_bots
                    .iter()
                    .find(|b| b.name == bname)
                    .with_context(|| format!("bot `{bname}` not found"))?;
                bot_ids.push(found.id);
            }
            send_frame(&mut ws, &ClientFrame::CreateRoom { name, bot_ids }).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::RoomUpdated { room } => {
                    println!(
                        "Created War-Room `{}` (id={}, {} bots).",
                        room.name,
                        room.id,
                        room.bot_ids.len()
                    );
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
        RoomAction::Send { room, message } => {
            send_frame(&mut ws, &ClientFrame::ListRooms).await?;
            let rooms = match recv_frame(&mut ws).await? {
                ServerFrame::Rooms { rooms } => rooms,
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            };
            let target = rooms
                .into_iter()
                .find(|r| r.name == room || r.id.to_string() == room)
                .with_context(|| format!("room `{room}` not found"))?;
            send_frame(
                &mut ws,
                &ClientFrame::SendRoomMessage {
                    room_id: target.id,
                    text: message,
                },
            )
            .await?;
            send_frame(&mut ws, &ClientFrame::Ping).await?;
            match recv_frame(&mut ws).await? {
                ServerFrame::Pong | ServerFrame::RoomMessageAdded { .. } => {
                    println!("Posted to War-Room `{}`.", target.name);
                }
                ServerFrame::Error { message, .. } => bail!("{message}"),
                other => bail!("unexpected reply: {other:?}"),
            }
        }
    }
    Ok(())
}
