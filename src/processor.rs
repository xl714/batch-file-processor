//! Background processing logic.
//! This runs in a separate tokio task.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::process::Command;
use walkdir::WalkDir;
use std::fs::File;
use std::io::{BufRead, BufReader};


/// Represents the status of a single file processing task.
#[derive(Debug, Clone)]
pub struct TaskState {
    pub file_name: String,
    pub command: String,
    pub output_log: String,
    pub status: TaskStatus,
    pub result_file_path: Option<PathBuf>,
    pub line_count: Option<usize>,
    pub process_id: Option<u32>,
}

/// Enum for the different states a task can be in.
#[derive(Debug, Clone)]
pub enum TaskStatus {
    Pending,
    Running,
    Success,
    Failed(String),
}


/// Bundles all shared state for a background task.
pub struct TaskContext {
    pub input_dir: String,
    pub output_dir: String,
    pub project_base_dir: String,
    pub command_template: String,
    pub result_filename_pattern: String,
    pub include_pattern: String,
    pub recursive: bool,
    pub is_processing: Arc<AtomicBool>,
    pub stop_signal: Arc<AtomicBool>,
    pub process_status: Arc<Mutex<String>>,
    pub task_states: Arc<Mutex<Vec<TaskState>>>,
    pub total_files: Arc<Mutex<usize>>,
    pub processed_files: Arc<Mutex<usize>>,
}

/// Compte le nombre de lignes d'un fichier texte.
/// Retourne None en cas d'erreur.
fn count_lines_in_file(path: &Path) -> Option<usize> {
    let file = File::open(path).ok()?;
    let reader = BufReader::new(file);

    let mut count = 0usize;
    for line in reader.lines() {
        if line.is_err() {
            // On peut choisir de retourner None en cas d'erreur de lecture
            return None;
        }
        count += 1;
    }
    Some(count)
}


/// Scans the input directory for files matching the pattern.
fn scan_files(
    input_dir: &str,
    include_pattern: &str,
    recursive: bool,
) -> Result<Vec<PathBuf>, String> {
    let glob_pattern = match glob::Pattern::new(include_pattern) {
        Ok(p) => p,
        Err(e) => return Err(format!("Error: Invalid glob pattern: {}", e)),
    };

    let mut walker = WalkDir::new(input_dir);
    if !recursive {
        walker = walker.max_depth(1);
    }

    let mut files_to_process = Vec::new();
    for entry in walker.into_iter().filter_map(|e| e.ok()) {
        if entry.file_type().is_file() {
            if glob_pattern.matches(entry.file_name().to_str().unwrap_or_default()) {
                files_to_process.push(entry.path().to_path_buf());
            }
        }
    }
    Ok(files_to_process)
}

/// Initializes the task_states vector with pending tasks.
fn initialize_task_states(task_states: &Arc<Mutex<Vec<TaskState>>>, files: &[PathBuf]) {
    let mut tasks = task_states.lock().unwrap();
    tasks.clear();
    for input_path in files {
        let line_count = count_lines_in_file(input_path);

        tasks.push(TaskState {
            file_name: input_path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string(),
            command: String::new(),
            output_log: String::new(),
            status: TaskStatus::Pending,
            result_file_path: None,
            line_count,
            process_id: None,
        });
    }
}

/// The main function for the background parralel processing thread.
pub async fn run_processing(ctx: TaskContext) {
    let TaskContext {
        input_dir,
        output_dir,
        project_base_dir,
        command_template,
        result_filename_pattern,
        include_pattern,
        recursive,
        is_processing,
        stop_signal,
        process_status,
        task_states,
        total_files,
        processed_files,
    } = ctx;
    
    let mut final_status = "All commands launched.".to_string();

    // --- 1. Scan for files ---
    let files_to_process = match scan_files(&input_dir, &include_pattern, recursive) {
        Ok(files) => files,
        Err(e) => {
            final_status = e;
            is_processing.store(false, Ordering::Relaxed);
            *process_status.lock().unwrap() = final_status;
            return;
        }
    };
    
    if files_to_process.is_empty() {
        final_status = "No files found matching the pattern.".to_string();
        is_processing.store(false, Ordering::Relaxed);
        *process_status.lock().unwrap() = final_status;
        return;
    }

    *total_files.lock().unwrap() = files_to_process.len();
    *process_status.lock().unwrap() = format!("Found {} files. Starting to launch commands...", files_to_process.len());

    // --- 2. Create output directory ---
    if let Err(e) = tokio::fs::create_dir_all(&output_dir).await {
        final_status = format!("Error creating output directory: {}", e);
        is_processing.store(false, Ordering::Relaxed);
        *process_status.lock().unwrap() = final_status;
        return;
    }

    // --- 3. Initialize Task States ---
    initialize_task_states(&task_states, &files_to_process);

    // --- 4. Process each file (LANCEMENT RAPIDE EN PARALLÈLE) ---
    for (index, input_path) in files_to_process.iter().enumerate() {
        if stop_signal.load(Ordering::Relaxed) {
            final_status = "Processing stopped by user.".to_string();
            break;
        }

        *process_status.lock().unwrap() = format!(
            "Launching command {}/{}...",
            index + 1,
            files_to_process.len()
        );

        {
            let mut tasks = task_states.lock().unwrap();
            if let Some(task) = tasks.get_mut(index) {
                task.status = TaskStatus::Running;
            }
        }

        // Génère la commande
        let (command, result_path, error_msg) = generate_command(
            &command_template,
            &input_dir,
            &output_dir,
            &result_filename_pattern,
            input_path,
            true,
        );
        
        // Stocke le chemin du résultat
        {
            let mut tasks = task_states.lock().unwrap();
            if let Some(task) = tasks.get_mut(index) {
                task.result_file_path = Some(result_path.clone());
            }
        }

        if let Some(err) = error_msg {
            let mut tasks = task_states.lock().unwrap();
            if let Some(task) = tasks.get_mut(index) {
                task.status = TaskStatus::Failed(err.clone());
                task.output_log = err;
            }
            *processed_files.lock().unwrap() += 1;
            continue;
        }

        // Store the generated command
        {
            let mut tasks = task_states.lock().unwrap();
            if let Some(task) = tasks.get_mut(index) {
                task.command = command.clone();
            }
        }
        
        // Lance la commande SANS attendre qu'elle se termine
        let launch_result = spawn_background_command(&command, &project_base_dir, &result_path).await;

        match launch_result {
            Ok(pid) => {
                let mut tasks = task_states.lock().unwrap();
                if let Some(task) = tasks.get_mut(index) {
                    task.status = TaskStatus::Success;
                    task.process_id = Some(pid);
                    task.output_log = format!(
                        "✓ Command launched successfully in background.\nPID: {}\nResult file: {}",
                        pid,
                        result_path.display()
                    );
                }
            }
            Err(e) => {
                let mut tasks = task_states.lock().unwrap();
                if let Some(task) = tasks.get_mut(index) {
                    task.status = TaskStatus::Failed(e.clone());
                    task.output_log = e;
                }
            }
        }
        
        *processed_files.lock().unwrap() += 1;
        
        // Petit délai pour éviter de surcharger le système
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // --- 5. Si on a été stoppé, tue tous les processus lancés ---
    if stop_signal.load(Ordering::Relaxed) {
        kill_all_running_processes(&task_states).await;
        final_status = "Processing stopped. All running processes killed.".to_string();
    }

    // --- 6. Finalize ---
    *process_status.lock().unwrap() = final_status;
    is_processing.store(false, Ordering::Relaxed);
    stop_signal.store(false, Ordering::Relaxed);
}

// Fonction pour tuer tous les processus ---
async fn kill_all_running_processes(task_states: &Arc<Mutex<Vec<TaskState>>>) {
    let pids: Vec<u32> = {
        let tasks = task_states.lock().unwrap();
        tasks.iter()
            .filter_map(|task| task.process_id)
            .collect()
    };

    for pid in pids {
        let _ = kill_process(pid).await;
    }
}

// Fonction pour tuer un processus par PID ---
async fn kill_process(pid: u32) -> Result<(), String> {
    #[cfg(not(target_os = "windows"))]
    let kill_cmd = format!("kill -9 {}", pid);
    
    #[cfg(target_os = "windows")]
    let kill_cmd = format!("taskkill /F /PID {}", pid);

    let _ = run_command(&kill_cmd, None).await;
    Ok(())
}

/// The function for the "Display commands" preview.
pub async fn run_command_preview(ctx: TaskContext) {
    let TaskContext {
        input_dir,
        output_dir,
        project_base_dir,
        command_template,
        result_filename_pattern,
        include_pattern,
        recursive,
        is_processing,
        stop_signal,
        process_status,
        task_states,
        total_files,
        processed_files,
    } = ctx;
    
    let mut final_status = "Command preview finished.".to_string();

    // --- 1. Scan for files ---
    let files_to_process = match scan_files(&input_dir, &include_pattern, recursive) {
        Ok(files) => files,
        Err(e) => {
            final_status = e;
            is_processing.store(false, Ordering::Relaxed);
            *process_status.lock().unwrap() = final_status;
            return;
        }
    };
    
    if files_to_process.is_empty() {
        final_status = "No files found matching the pattern.".to_string();
        is_processing.store(false, Ordering::Relaxed);
        *process_status.lock().unwrap() = final_status;
        return;
    }

    *total_files.lock().unwrap() = files_to_process.len();
    *process_status.lock().unwrap() = format!("Found {} files. Generating commands...", files_to_process.len());

    // --- 2. Initialize Task States ---
    initialize_task_states(&task_states, &files_to_process);

    // --- 3. Generate command for each file ---
    for (index, input_path) in files_to_process.iter().enumerate() {
        if stop_signal.load(Ordering::Relaxed) {
            final_status = "Preview stopped by user.".to_string();
            break;
        }

        *process_status.lock().unwrap() = format!(
            "Generating command {}/{}...",
            index + 1,
            files_to_process.len()
        );

        let (command, result_path, error_msg) = generate_command(
            &command_template,
            &input_dir,
            &output_dir,
            &result_filename_pattern,
            input_path,
            false,
        );

        {
            let mut tasks = task_states.lock().unwrap();
            if let Some(task) = tasks.get_mut(index) {
                task.result_file_path = Some(result_path);
                
                if let Some(err) = error_msg {
                    task.command = "N/A".to_string();
                    task.status = TaskStatus::Failed(err.clone());
                    task.output_log = err;
                } else {
                    task.command = command;
                    task.status = TaskStatus::Success;
                    task.output_log = format!(
                        "Command preview generated successfully.\nWorking Dir: {}\n",
                        project_base_dir
                    );
                }
            }
        }
        
        *processed_files.lock().unwrap() += 1;
    }

    // --- 4. Finalize ---
    *process_status.lock().unwrap() = final_status;
    is_processing.store(false, Ordering::Relaxed);
    stop_signal.store(false, Ordering::Relaxed);
}

/// Generates the final command string and output path from the template.
fn generate_command(
    command_template: &str,
    input_dir: &str,
    output_dir: &str,
    result_filename_pattern: &str,
    input_path: &Path,
    create_dirs: bool,
) -> (String, PathBuf, Option<String>) {
    
    let input_path_str = input_path.to_string_lossy().to_string();
    let input_file = input_path.file_name().unwrap_or_default().to_string_lossy().to_string();
    let input_stem = input_path.file_stem().unwrap_or_default().to_string_lossy().to_string();
    
    let relative_path = input_path.strip_prefix(input_dir).unwrap_or(input_path.as_ref());
    let output_path_str = Path::new(output_dir).join(relative_path).to_string_lossy().to_string();

    let user_command = command_template
        .replace("{input_path}", &input_path_str)
        .replace("{output_path}", &output_path_str)
        .replace("{input_file}", &input_file)
        .replace("{input_stem}", &input_stem)
        .replace("{output_dir}", output_dir);

    let result_file_name = result_filename_pattern
        .replace("{input_file}", &input_file)
        .replace("{input_stem}", &input_stem);
        
    let result_file_path = Path::new(output_dir).join(&result_file_name);
    let result_file_path_str = result_file_path.to_string_lossy().to_string();

    if create_dirs {
        if let Some(parent) = result_file_path.parent() {
            if !parent.exists() {
                if let Err(e) = std::fs::create_dir_all(parent) {
                    return (String::new(), result_file_path, Some(format!("Failed to create output parent dir: {}", e)));
                }
            }
        }
    }

    // Commande sans nohup, on la lance avec spawn ---
    let final_command = format!(
        "{} > \"{}\" 2>&1",
        user_command,
        result_file_path_str
    );

    (final_command, result_file_path, None)
}

// Lance une commande en arrière-plan et retourne son PID ---
async fn spawn_background_command(
    command: &str,
    working_dir: &str,
    _result_path: &Path,
) -> Result<u32, String> {
    
    if !Path::new(working_dir).exists() {
        return Err(format!("Working directory does not exist: {}", working_dir));
    }

    #[cfg(target_os = "windows")]
    let mut cmd = Command::new("cmd");
    #[cfg(target_os = "windows")]
    cmd.args(&["/C", command]);

    #[cfg(not(target_os = "windows"))]
    let mut cmd = Command::new("sh");
    #[cfg(not(target_os = "windows"))]
    cmd.args(&["-c", command]);

    cmd.current_dir(working_dir);
    
    // --- IMPORTANT : spawn() au lieu de output() ---
    // Ceci lance le processus SANS attendre qu'il se termine
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());

    match cmd.spawn() {
        Ok(child) => {
            let pid = child.id().ok_or("Failed to get process ID")?;
            
            // On ne wait() PAS le child - il continue en arrière-plan
            // On l'oublie volontairement (il devient orphelin et continue)
            std::mem::forget(child);
            
            Ok(pid)
        }
        Err(e) => Err(format!("Failed to spawn command: {}", e)),
    }
}

/// Executes a command string using the shell.
/// Returns `Ok((stdout, stderr))` or `Err(error_message)`.
pub async fn run_command(
    command: &str, 
    working_dir: Option<&str>
) -> Result<(String, String), String> {
    
    let to_string_lossy = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).to_string();

    #[cfg(target_os = "windows")]
    let mut cmd = Command::new("cmd");
    #[cfg(target_os = "windows")]
    cmd.arg("/C");

    #[cfg(not(target_os = "windows"))]
    let mut cmd = Command::new("sh");
    #[cfg(not(target_os = "windows"))]
    cmd.arg("-c");

    cmd.arg(command);

    if let Some(dir) = working_dir {
        if !Path::new(dir).exists() {
            return Err(format!("Working directory does not exist: {}", dir));
        }
        cmd.current_dir(dir);
    }

    match cmd.output().await {
        Ok(output) => {
            if output.status.success() {
                Ok((
                    to_string_lossy(output.stdout),
                    to_string_lossy(output.stderr),
                ))
            } else {
                let err_msg = format!(
                    "Command failed with code: {}.\n--- STDOUT ---\n{}\n--- STDERR ---\n{}",
                    output.status.code().unwrap_or(-1),
                    to_string_lossy(output.stdout),
                    to_string_lossy(output.stderr)
                );
                Err(err_msg)
            }
        }
        Err(e) => Err(format!("Failed to execute command: {}", e)),
    }
}

/// Boucle de tâche de fond qui exécute `wc` et `tail`
pub async fn run_monitoring_loop(
    stop_signal: Arc<AtomicBool>,
    monitoring_output: Arc<Mutex<String>>,
    result_file_path: PathBuf,
) {
    let file_path_str = result_file_path.display().to_string();
    
    let wc_cmd = format!("wc -l \"{}\"", file_path_str);
    let tail_cmd = format!("tail -n 10 \"{}\"", file_path_str);

    while !stop_signal.load(Ordering::Relaxed) {
        let wc_result = run_command(&wc_cmd, None).await;
        let tail_result = run_command(&tail_cmd, None).await;

        let wc_line = match wc_result {
            Ok((stdout, _)) => format!("Lines: {}", stdout.trim()),
            Err(e) => {
                if e.contains("No such file or directory") || e.contains("No such file") {
                    "File not yet created.".to_string()
                } else {
                    format!("wc error: {}", e)
                }
            }
        };

        let tail_lines = match tail_result {
            Ok((stdout, stderr)) => {
                if stdout.is_empty() && stderr.is_empty() {
                    "(No output yet)".to_string()
                } else {
                    format!("--- TAIL (last 10 lines) ---\n{}{}", stdout, stderr)
                }
            }
            Err(e) => {
                if e.contains("No such file or directory") || e.contains("No such file") {
                    "(Waiting for file...)\n".to_string()
                } else {
                    format!("tail error: {}", e)
                }
            }
        };

        let final_output = format!("{}\n\n{}", wc_line, tail_lines);
        {
            *monitoring_output.lock().unwrap() = final_output;
        }

        tokio::time::sleep(Duration::from_secs(2)).await;
    }

    {
        *monitoring_output.lock().unwrap() = "Monitoring stopped.".to_string();
    }
}