//! File handler

use eframe::egui::{self, DroppedFile, Id, Modal};
use ehttp::Request;
use poll_promise::Promise;
use std::{fmt::Debug, path::PathBuf, sync::Arc};

use crate::errors::AppError;

/// File object
#[derive(Default, Clone)]
pub struct File {
    /// File data
    pub data: Vec<u8>,
    /// Path or filename
    pub path: PathBuf,
}

impl Debug for File {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug_fmt = f.debug_struct("File");
        debug_fmt.field("path", &self.path);
        debug_fmt.field("data", &self.data.len());
        debug_fmt.finish()
    }
}

/// File Handler
#[derive(Default, serde::Deserialize, serde::Serialize)]
pub struct FileHandler {
    /// Dropped files handler
    #[serde(skip)]
    files_queue: Vec<FileType>,

    /// File upload handling
    #[serde(skip)]
    file_upload: Option<Promise<Result<FileState, AppError>>>,

    /// From URL settings
    from_url: Option<(String, Method, String, bool)>,
}

/// File type
#[derive(Debug)]
pub enum FileType {
    /// Dropped file
    Dropped(Arc<dyn egui::DroppedFile + Send + Sync>),
    /// From a path
    Path(PathBuf),
    /// From an URL
    Url(Request),
}

/// Method
#[derive(Debug, PartialEq, Copy, Clone, serde::Deserialize, serde::Serialize)]
pub(crate) enum Method {
    /// GET
    Get,
    /// HEAD
    Head,
    /// POST
    Post,
}

/// File state
#[derive(Clone, Debug)]
pub enum FileState {
    /// File is not selected
    NotSelected,
    /// File is being uploaded or selected
    UploadedOrSelected,
    /// No file upload
    NoUpload,
    /// File is ready
    Ready(File),
}

impl Debug for FileHandler {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug_fmt = f.debug_struct("FileHandler");
        debug_fmt.field("files_queue", &self.files_queue);
        if self.file_upload.is_some() {
            let val = String::new();
            debug_fmt.field("file_upload", &val);
        }
        debug_fmt.field("from_url", &self.from_url);
        debug_fmt.finish()
    }
}

impl FileHandler {
    /// Add a file to queue
    pub fn queue_file(&mut self, file: FileType) {
        self.files_queue.push(file);
    }

    /// Handle the file
    #[cfg(target_arch = "wasm32")]
    pub fn handle_file_open(&mut self) {
        self.file_upload = Some(Promise::spawn_local(async {
            log::info!("rfd start");
            let file_selected = rfd::AsyncFileDialog::new().pick_file().await;
            log::info!("rfd result {:?}", file_selected);
            if let Some(curr_file) = file_selected {
                let buf = curr_file.read().await;
                return Ok(FileState::Ready(File {
                    data: buf,
                    path: PathBuf::from(curr_file.file_name()),
                }));
            }
            // no file selected
            Ok(FileState::NotSelected)
        }));
    }

    /// Handle the file
    #[cfg(not(target_arch = "wasm32"))]
    pub fn handle_file_open(&mut self) {
        self.file_upload = Some(Promise::spawn_thread("slow", move || {
            if let Some(path_buf) = rfd::FileDialog::new().pick_file() {
                // read file as string
                return load_from_path(&path_buf);
            }
            // no file selected
            Ok(FileState::NotSelected)
        }));
    }

    /// Reset the `file_handler`
    pub fn reset(&mut self) {
        self.file_upload = None;
    }

    /// Handle file dropped
    fn handle_file_dropped(&mut self, ctx: &egui::Context) {
        ctx.input(|i| {
            for one_file in &i.raw.dropped_files {
                self.files_queue.push(FileType::Dropped(one_file.clone()));
            }
        });
        if self.files_queue.is_empty() {
            return;
        }
        if self.file_upload.is_some() {
            return;
        }
        let file = self.files_queue.remove(0);
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.file_upload = Some(Promise::spawn_thread("slow", move || match file {
                FileType::Dropped(dropped_file) => load_from_dropped_file(&dropped_file),
                FileType::Url(req) => load_from_url(&req),
                FileType::Path(path) => load_from_path(&path),
            }));
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.file_upload = Some(Promise::spawn_local(async move {
                match file {
                    FileType::Dropped(dropped_file) => {
                        load_from_dropped_file_async(dropped_file).await
                    }
                    FileType::Url(req) => load_from_url_async(req).await,
                    FileType::Path(_path) => return Err("Cannot load from path in WASM".into()),
                }
            }));
        }
        ctx.request_repaint();
    }

    /// Handle the files
    /// # Errors
    /// Can return an error if fails to handle files
    pub fn handle_files(&mut self, ctx: &egui::Context) -> Result<Option<File>, AppError> {
        let file_upload_state = match &self.file_upload {
            Some(result) => match result.ready() {
                Some(Ok(state)) => Ok(state.clone()),
                Some(Err(e)) => Err(e.clone()),
                None => Ok(FileState::UploadedOrSelected), // promise not ready
            },
            None => Ok(FileState::NoUpload), // no file upload
        };
        match file_upload_state {
            Ok(state) => match state {
                FileState::NotSelected => {
                    log::info!("No file selected");
                    self.reset();
                }
                FileState::UploadedOrSelected => {
                    log::info!("File is being uploaded or selected...");
                    ctx.request_repaint();
                    return Ok(None);
                }
                FileState::Ready(data) => {
                    log::info!("File uploaded successfully");
                    ctx.request_repaint();
                    self.reset();
                    return Ok(Some(data));
                }
                FileState::NoUpload => {
                    self.reset();
                }
            },
            Err(e) => {
                self.reset();
                return Err(e);
            }
        }
        self.handle_file_dropped(ctx);
        Ok(None)
    }

    /// Show ui of file handler
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let mut should_load = false;
        if let Some((url, method, body, is_json)) = &mut self.from_url {
            let modal = Modal::new(Id::unique("modal_file_handler_url")).show(ui.ctx(), |ui| {
                ui.label("Load from URL");
                ui.horizontal(|ui| {
                    ui.selectable_value(method, Method::Get, "GET");
                    ui.selectable_value(method, Method::Head, "HEAD");
                    ui.selectable_value(method, Method::Post, "POST");
                });
                ui.horizontal(|ui| {
                    ui.label("URL: ");
                    ui.text_edit_singleline(url);
                });
                if *method == Method::Post {
                    ui.checkbox(&mut *is_json, "Is JSON");
                    ui.text_edit_multiline(body);
                }
                egui::Sides::new().show(
                    ui,
                    |modal_ui| {
                        if modal_ui.button("Cancel").clicked() {
                            modal_ui.close();
                        }
                    },
                    |modal_ui| {
                        if modal_ui.button("Load").clicked() {
                            should_load = true;
                            modal_ui.close();
                        }
                    },
                );
            });
            if should_load {
                self.load_from_url();
            }

            if modal.should_close() {
                self.from_url = None;
            }
        }
    }

    /// open modal for URL
    pub fn open_file_from_url(&mut self) {
        self.from_url = Some((
            String::new(),
            Method::Get,
            r#"["posting some json"]"#.to_string(),
            true,
        ));
    }

    /// Load from URL
    fn load_from_url(&mut self) {
        if let Some((url, method, body, is_json)) = &self.from_url {
            log::info!("Loading from URL: {url}");
            let request = match method {
                Method::Get => ehttp::Request::get(url),
                Method::Head => ehttp::Request::head(url),
                Method::Post => {
                    if *is_json {
                        ehttp::Request {
                            headers: ehttp::Headers::new(&[
                                ("Accept", "*/*"),
                                ("Content-Type", "application/json; charset=utf-8"),
                            ]),
                            ..ehttp::Request::post(url, body.as_bytes().to_vec())
                        }
                    } else {
                        ehttp::Request::post(url, body.as_bytes().to_vec())
                    }
                }
            };
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.file_upload = Some(Promise::spawn_thread("file_upload_from_url", move || {
                    load_from_url(&request)
                }));
            }
            #[cfg(target_arch = "wasm32")]
            {
                self.file_upload = Some(Promise::spawn_local(async {
                    load_from_url_async(request).await
                }));
            }
        }
        self.from_url = None;
    }
}

/// extract filename
fn extract_filename(url: &str) -> PathBuf {
    // url deps is too big
    let filename = url
        .split('?')
        .next()
        .unwrap_or(url)
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("file_from_url.bin");

    PathBuf::from(filename)
}

/// Load from Dropped file (WASM)
#[cfg(not(target_arch = "wasm32"))]
fn load_from_dropped_file(
    file: &Arc<dyn DroppedFile + Send + Sync>,
) -> Result<FileState, AppError> {
    let path = file.path();
    let buf = std::fs::read(path);
    let buf = match buf {
        Ok(v) => v,
        Err(e) => {
            log::warn!("{e:?}");
            return Err(AppError::new(e.to_string()));
        }
    };
    Ok(FileState::Ready(File {
        data: buf,
        path: path.to_path_buf(),
    }))
}

/// Load from Dropped file (WASM)
#[cfg(target_arch = "wasm32")]
async fn load_from_dropped_file_async(
    file: Arc<dyn DroppedFile + Send + Sync>,
) -> Result<FileState, AppError> {
    let path = file.path();
    if let Ok(buf) = file.bytes_async().await {
        return Ok(FileState::Ready(File {
            data: buf,
            path: path.to_path_buf(),
        }));
    }
    // no file selected
    Ok(FileState::NotSelected)
}

/// Load from URL
#[cfg(not(target_arch = "wasm32"))]
fn load_from_url(req: &Request) -> Result<FileState, AppError> {
    let response_res = ehttp::fetch_blocking(req);
    match response_res {
        Ok(response) => {
            let path = extract_filename(&response.url);
            Ok(FileState::Ready(File {
                data: response.bytes,
                path,
            }))
        }
        Err(err) => Err(err.into()),
    }
}

/// Load from url async (WASM)
#[cfg(target_arch = "wasm32")]
async fn load_from_url_async(req: Request) -> Result<FileState, AppError> {
    let resp_promise = ehttp::fetch_async(req);
    let response_res = resp_promise.await;

    match response_res {
        Ok(response) => {
            let path = extract_filename(&response.url);
            Ok(FileState::Ready(File {
                data: response.bytes,
                path,
            }))
        }
        Err(err) => Err(err.into()),
    }
}

/// Load from path
#[cfg(not(target_arch = "wasm32"))]
fn load_from_path(path_buf: &PathBuf) -> Result<FileState, AppError> {
    use std::fs;
    let absolute_path = match fs::canonicalize(path_buf) {
        Ok(path) => path,
        Err(e) => {
            return Err(AppError::new(format!(
                "Unable to access path '{}': {e}",
                path_buf.display()
            )));
        }
    };
    let buf = std::fs::read(&absolute_path);
    let buf = match buf {
        Ok(v) => v,
        Err(e) => {
            log::warn!("{e:?}");
            return Err(AppError::new(format!(
                "Unable to read file '{}': {e}",
                absolute_path.display()
            )));
        }
    };
    Ok(FileState::Ready(File {
        data: buf,
        path: absolute_path,
    }))
}
