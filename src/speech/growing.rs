//! The sound of a synthesis while it is made: the file it grows, and what a reader of that file waits on. A reader
//! follows the file up to what was written and waits for more until the sound is finished or broken off.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use axum::body::Bytes;
use futures_util::Stream;
use tokio::fs::File;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;

// The most bytes of the file one piece of a follower's stream carries.
const PIECE: u64 = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
  Going,
  Finished,
  Broken,
}

#[derive(Clone, Copy, Debug)]
struct Growth {
  written: u64,
  end: End,
}

// Each sound being made: its file, and how far it has come.
type Sounds = HashMap<i64, (PathBuf, watch::Receiver<Growth>)>;

/// The sounds being made in this process, by their synthesis.
#[derive(Clone, Debug, Default)]
pub struct Growing(Arc<Mutex<Sounds>>);

impl Growing {
  /// The file of `synthesis` made at `path`, and the writer that grows it.
  pub async fn begin(&self, synthesis: i64, path: &Path) -> io::Result<Sounding> {
    let file = File::create(path).await?;
    let (sender, receiver) = watch::channel(Growth {
      written: 0,
      end: End::Going,
    });

    self
      .0
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .insert(synthesis, (path.to_path_buf(), receiver));

    Ok(Sounding {
      registry: self.clone(),
      synthesis,
      path: path.to_path_buf(),
      file,
      sender,
      written: 0,
      finished: false,
      passing: false,
    })
  }

  /// A follower of the sound `synthesis` is making, or none where this process makes none.
  pub fn follow(&self, synthesis: i64) -> Option<Follow> {
    self
      .0
      .lock()
      .unwrap_or_else(PoisonError::into_inner)
      .get(&synthesis)
      .cloned()
      .map(|(path, growth)| Follow { path, growth })
  }

  fn forget(&self, synthesis: i64) {
    self.0.lock().unwrap_or_else(PoisonError::into_inner).remove(&synthesis);
  }
}

/// The writer of a sound being made. Dropped before it is finished, it breaks the sound off for its followers and
/// removes the file, so no half a sound is kept; a passing file, one another is made from, is removed however it ends.
pub struct Sounding {
  registry: Growing,
  synthesis: i64,
  path: PathBuf,
  file: File,
  sender: watch::Sender<Growth>,
  written: u64,
  finished: bool,
  passing: bool,
}

impl Sounding {
  /// `bytes` appended to the file and shown to its followers.
  pub async fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
    self.file.write_all(bytes).await?;
    self.file.flush().await?;
    self.written += bytes.len() as u64;
    self.sender.send_replace(Growth {
      written: self.written,
      end: End::Going,
    });

    Ok(())
  }

  /// The file is kept only while the sound is made.
  pub fn pass(&mut self) {
    self.passing = true;
  }

  /// The sound is whole: its followers read to its end, while those who come still find it here.
  pub fn end(&mut self) {
    self.finished = true;
    self.sender.send_replace(Growth {
      written: self.written,
      end: End::Finished,
    });
  }

  /// The sound ended whole: its followers read to its end, and the file stays.
  pub fn finish(mut self) {
    self.end();
  }
}

impl Drop for Sounding {
  fn drop(&mut self) {
    if !self.finished {
      self.sender.send_replace(Growth {
        written: self.written,
        end: End::Broken,
      });
    }

    if !self.finished || self.passing {
      let _ = std::fs::remove_file(&self.path);
    }

    self.registry.forget(self.synthesis);
  }
}

/// A reader of a sound being made.
pub struct Follow {
  path: PathBuf,
  growth: watch::Receiver<Growth>,
}

impl Follow {
  /// The media type of the sound, by its file.
  pub fn kind(&self) -> &'static str {
    if self.path.extension().is_some_and(|extension| extension == "wav") {
      "audio/wav"
    } else {
      "audio/ogg"
    }
  }

  /// The sound's bytes as they are written, ended with the sound; a sound broken off ends the stream in an error, so
  /// the connection carrying it is cut and no half a sound reads as a whole one.
  pub fn stream(self) -> impl Stream<Item = io::Result<Bytes>> {
    futures_util::stream::unfold(Some((self.growth, None::<File>, 0_u64, self.path)), |state| async move {
      let (mut growth, file, mut read, path) = state?;
      let mut file = match file {
        Some(file) => file,
        None => match File::open(&path).await {
          Ok(file) => file,
          Err(why) => return Some((Err(why), None)),
        },
      };

      loop {
        let seen = *growth.borrow_and_update();

        if read < seen.written {
          let mut piece = vec![0_u8; (seen.written - read).min(PIECE) as usize];

          return match file.read_exact(&mut piece).await {
            Ok(_) => {
              read += piece.len() as u64;

              Some((Ok(Bytes::from(piece)), Some((growth, Some(file), read, path))))
            }
            Err(why) => Some((Err(why), None)),
          };
        }

        match seen.end {
          End::Finished => return None,
          End::Broken => return Some((Err(io::Error::other("the sound was broken off")), None)),
          End::Going => {
            if growth.changed().await.is_err() && growth.borrow().end == End::Going {
              return Some((Err(io::Error::other("the sound was broken off")), None));
            }
          }
        }
      }
    })
  }
}
