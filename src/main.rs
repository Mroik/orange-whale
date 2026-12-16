use std::{
    env::var,
    fs::{File, metadata, remove_file},
    io::Read,
    os::unix::fs::FileTypeExt,
    time::{Duration, UNIX_EPOCH},
};

use anyhow::Result;
use clokwerk::{AsyncScheduler, Interval};
use flate2::{Compression, GzBuilder};
use log::{debug, error, info};
use rpgpie::{
    certificate::Certificate,
    message::{SignatureMode, encrypt},
    policy::Seipd,
};
use tar::Builder;
use teloxide::{Bot, prelude::Requester, types::InputFile};
use tokio::time::sleep;

const MAX_FILE_SIZE: usize = 50000000;
const BACKUP: &str = "backup";
const BACKUP_ENCRYPTED: &str = "backup_encrypted";

#[tokio::main]
async fn main() -> Result<()> {
    env_logger::init();
    let mut scheduler = AsyncScheduler::new();
    let interval = var("INTERVAL")?.parse::<u32>()?;

    scheduler.every(Interval::Hours(interval)).run(|| async {
        if let Err(e) = backup().await {
            println!("There was an error: {}", e);
        }
    });

    info!("Program set to backup every {} hours", interval);

    info!("Running first backup out of schedule");
    backup().await?;

    loop {
        scheduler.run_pending().await;
        sleep(Duration::from_secs(30)).await;
    }
}

async fn backup() -> Result<()> {
    info!("Running a backup");
    let chat_id = var("CHAT_ID").unwrap();
    let locations: Vec<String> = var("LOCATIONS")
        .unwrap()
        .trim()
        .split(':')
        .map(|s| s.to_string())
        .collect();

    archive(&locations)?;
    let bot = Bot::from_env();
    if let Err(e) = encrypt_data("pub.txt") {
        error!("could NOT encrypt: {}", e);
        bot.send_message(chat_id.clone(), format!("could NOT encrypt: {}", e))
            .await?;
        return Ok(());
    }
    remove_file(BACKUP)?;

    let total = metadata(BACKUP_ENCRYPTED)?.len() as usize;
    let mut data_to_send = File::open(BACKUP_ENCRYPTED)?;

    bot.send_message(chat_id.clone(), UNIX_EPOCH.elapsed()?.as_secs().to_string())
        .await?;

    let mut rr;
    let mut part = 0;
    let mut read = 0;
    loop {
        let mut buf = vec![
            0;
            if total - read < MAX_FILE_SIZE {
                total - read
            } else {
                MAX_FILE_SIZE
            }
        ];

        rr = data_to_send.read(&mut buf)?;
        read += rr;
        debug!("Read {} bytes", rr);

        let data = InputFile::memory(buf).file_name(format!("part_{:06}", part));

        loop {
            match bot.send_document(chat_id.clone(), data.clone()).await {
                Ok(_) => break,
                Err(teloxide::RequestError::RetryAfter(n)) => {
                    error!("Awaiting {} seconds", n.seconds());
                    sleep(Duration::from_secs(n.seconds() as u64)).await
                }
                Err(err) => {
                    error!("{}\nAwaiting 8 seconds", err);
                    sleep(Duration::from_secs(8)).await
                }
            }
        }
        info!("Sent part {}", part);
        part += 1;

        if read >= total {
            break;
        }
    }

    drop(data_to_send);
    remove_file(BACKUP_ENCRYPTED)?;

    info!("Backup terminated");
    Ok(())
}

fn list_leafs(acc: &mut Vec<String>, path: &str) -> Result<()> {
    for e in std::fs::read_dir(path)?.flatten() {
        acc.push(format!("{}/{}", path, e.file_name().to_str().unwrap()));
        if e.file_type()?.is_dir() {
            list_leafs(
                acc,
                &format!("{}/{}", path, e.file_name().to_str().unwrap()),
            )?;
        }
    }
    Ok(())
}

fn archive(locations: &[String]) -> Result<()> {
    info!("Creating archive");
    let mut paths = Vec::new();
    let mut b = Builder::new(GzBuilder::new().write(File::create(BACKUP)?, Compression::default()));
    b.follow_symlinks(false);

    for loc in locations {
        list_leafs(&mut paths, loc)?;
    }

    for p in paths
        .iter()
        .filter(|item| !metadata(item).unwrap().file_type().is_socket())
    {
        b.append_path(p)?;
    }

    b.finish()?;
    info!("Archive created");
    Ok(())
}

fn encrypt_data(key_file: &str) -> Result<()> {
    info!("Encrypting archive");
    let rec = Certificate::load(&mut File::open(key_file)?)?;
    let mut plaintext = File::open(BACKUP)?;
    let mut output = File::create(BACKUP_ENCRYPTED)?;
    encrypt(
        Some(Seipd::SEIPD2),
        rec,
        Vec::new(),
        Vec::new(),
        &Vec::new(),
        &mut plaintext,
        SignatureMode::Binary,
        &mut output,
        false,
    )?;
    info!("Archive encrypted");
    Ok(())
}
