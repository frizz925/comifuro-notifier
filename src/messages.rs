use std::{
    collections::HashMap,
    fs::File,
    io::{BufRead, BufReader, BufWriter, Write},
};

const MESSAGES_FILE: &str = "messages.txt";

pub type Messages = HashMap<String, String>;

pub fn load_messages() -> std::io::Result<Messages> {
    let mut messages = HashMap::new();
    if !std::fs::exists(MESSAGES_FILE)? {
        return Ok(messages);
    }
    let file = File::open(MESSAGES_FILE)?;
    let reader = BufReader::new(file);
    for result in reader.lines() {
        let line = result?;
        if let Some((channel_id, message_id)) = line.trim().split_once(' ') {
            messages.insert(channel_id.to_owned(), message_id.to_owned());
        }
    }
    Ok(messages)
}

pub fn save_messages(messages: &Messages) -> std::io::Result<()> {
    let file = File::create(MESSAGES_FILE)?;
    let mut writer = BufWriter::new(file);
    for (channel_id, message_id) in messages.iter() {
        writeln!(writer, "{channel_id} {message_id}")?;
    }
    writer.flush()?;
    Ok(())
}
