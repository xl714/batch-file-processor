//! Main application logic for the Batch File Processor GUI.

// Fait en sorte de ne pas ouvrir une fenêtre de console sous Windows en release
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod processor;

use eframe::{egui, App, Frame};
use egui::Color32;
use processor::{run_monitoring_loop, TaskContext, TaskState, TaskStatus};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::sync::atomic::{AtomicBool, Ordering};

// --- Imports pour la sérialisation et la gestion de fichiers ---
use serde::{Deserialize, Serialize};
use std::fs;

/// Nom du fichier de configuration local
const CONFIG_FILE_NAME: &str = ".script-by-file-configs.json";
/// Nombre maximum de configurations à garder en historique
const MAX_HISTORY: usize = 10;

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct AppConfig {
    input_dir: String,
    output_dir: String,
    project_base_dir: String,
    result_filename_pattern: String,
    command_template: String,
    include_pattern: String,
    recursive: bool,
}

impl AppConfig {
    /// Crée une configuration à partir de l'état actuel de l'application
    fn from_app_state(app: &BatchProcessorApp) -> Self {
        Self {
            input_dir: app.input_dir.clone(),
            output_dir: app.output_dir.clone(),
            project_base_dir: app.project_base_dir.clone(),
            result_filename_pattern: app.result_filename_pattern.clone(),
            command_template: app.command_template.clone(),
            include_pattern: app.include_pattern.clone(),
            recursive: app.recursive,
        }
    }

    /// Génère un nom court pour l'affichage dans le menu de l'historique
    fn display_name(&self) -> String {
        let input_short = self.input_dir.split(|c| c == '/' || c == '\\')
            .last()
            .filter(|s| !s.is_empty())
            .unwrap_or("[no input]");
        
        let cmd_short = self.command_template.chars().take(40).collect::<String>();
        
        format!("{}  (Cmd: {}...)", input_short, cmd_short)
    }
}

/// The main application struct.
struct BatchProcessorApp {
    // --- UI State ---
    input_dir: String,
    output_dir: String,
    // --- NOUVEAU ---
    project_base_dir: String,
    command_template: String,
    // --- NOUVEAU ---
    result_filename_pattern: String,
    include_pattern: String,
    recursive: bool,
    dark_mode: bool,
    selected_task_index: Option<usize>,

    /// Historique des 10 dernières configurations
    config_history: Vec<AppConfig>,

    // --- Processing State ---
    is_processing: Arc<AtomicBool>,
    stop_signal: Arc<AtomicBool>,
    process_status: Arc<Mutex<String>>, // Statut global (ex: "Processing 3/100")
    total_files: Arc<Mutex<usize>>,
    processed_files: Arc<Mutex<usize>>,

    // --- Task List ---
    task_states: Arc<Mutex<Vec<TaskState>>>, // Liste détaillée des tâches

    // --- NOUVEAU : Monitoring State ---
    /// Le contenu textuel du panneau de monitoring
    monitoring_output: Arc<Mutex<String>>,
    /// Signal pour arrêter la boucle de monitoring
    monitoring_stop_signal: Arc<AtomicBool>,
    /// L'index de la tâche actuellement monitorée
    current_monitoring_index: Option<usize>,

    // --- Tokio Runtime ---
    runtime: tokio::runtime::Runtime,
}

/// Charge les configurations depuis le fichier JSON
fn load_configs() -> Vec<AppConfig> {
    if let Ok(file_content) = fs::read_to_string(CONFIG_FILE_NAME) {
        serde_json::from_str(&file_content).unwrap_or_else(|err| {
            eprintln!("Failed to parse config file: {}", err);
            Vec::new()
        })
    } else {
        Vec::new() // Pas de fichier, pas d'historique
    }
}

/// Sauvegarde les configurations dans le fichier JSON
fn save_configs(configs: &Vec<AppConfig>) {
    if let Ok(json) = serde_json::to_string_pretty(configs) {
        if let Err(err) = fs::write(CONFIG_FILE_NAME, json) {
            eprintln!("Failed to save config file: {}", err);
        }
    }
}


impl Default for BatchProcessorApp {
    fn default() -> Self {
        // Charge l'historique des configurations
        let config_history = load_configs();

        // Tente de charger la *dernière* configuration utilisée
        let (
            input_dir, 
            output_dir, 
            project_base_dir, 
            command_template, 
            result_filename_pattern, 
            include_pattern, 
            recursive
        ) = if let Some(last_config) = config_history.first() {
                // Utilise la config la plus récente
                (
                    last_config.input_dir.clone(),
                    last_config.output_dir.clone(),
                    last_config.project_base_dir.clone(),
                    last_config.command_template.clone(),
                    last_config.result_filename_pattern.clone(),
                    last_config.include_pattern.clone(),
                    last_config.recursive,
                )
            } else {
                // Valeurs par défaut si l'historique est vide
                (
                    String::new(),
                    String::new(),
                    "/projects/report-api".to_string(),
                    "python -m scripts.one_shot.aif_domains.check_domain_has_google_business_account --file={input_path} --domain-column=Domain".to_string(),
                    "{input_stem}.result.csv".to_string(),
                    "*.*".to_string(),
                    false,
                )
            };

        Self {
            input_dir,
            output_dir,
            project_base_dir,
            command_template,
            result_filename_pattern,
            include_pattern,
            recursive,
            dark_mode: true,
            selected_task_index: None,

            config_history, // Stocke l'historique chargé

            is_processing: Arc::new(AtomicBool::new(false)),
            stop_signal: Arc::new(AtomicBool::new(false)),
            process_status: Arc::new(Mutex::new("Ready.".to_string())),
            total_files: Arc::new(Mutex::new(0)),
            processed_files: Arc::new(Mutex::new(0)),

            task_states: Arc::new(Mutex::new(Vec::new())),

            // --- NOUVEAU ---
            monitoring_output: Arc::new(Mutex::new("Select a task to see live monitor.".to_string())),
            monitoring_stop_signal: Arc::new(AtomicBool::new(false)),
            current_monitoring_index: None,

            runtime: tokio::runtime::Runtime::new().expect("Failed to create tokio runtime"),
        }
    }
}

/// Entry point for the application.
fn main() -> Result<(), eframe::Error> {
    // Configuration de la fenêtre
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000.0, 800.0]) // Taille de fenêtre initiale plus grande
            .with_min_inner_size([600.0, 400.0]),
        ..Default::default()
    };

    // Lancement de l'application
    eframe::run_native(
        "Batch File Processor",
        options,
        Box::new(|cc| {
            // Configuration du style (mode sombre/clair)
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            // Application du "zoom"
            cc.egui_ctx.set_pixels_per_point(1.25);

            // Initialisation de l'état de l'application
            Ok(Box::new(BatchProcessorApp::default()))
        }),
    )
}

/// Implémentation de l'interface utilisateur (GUI)
impl App for BatchProcessorApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut Frame) {
        // --- Panneau de configuration (en haut) ---
        egui::TopBottomPanel::top("config_panel").show(ctx, |ui| {
            self.draw_config_panel(ui);
        });

        // --- Panneau de statut (en bas) ---
        egui::TopBottomPanel::bottom("status_panel").show(ctx, |ui| {
            self.draw_status_panel(ui);
        });

        // --- Panneau central (pour la liste des tâches) ---
        egui::CentralPanel::default().show(ctx, |ui| {
            self.draw_task_list_panel(ui);
        });

        // --- Panneau latéral (pour le détail de la tâche) ---
        if self.selected_task_index.is_some() {
            egui::SidePanel::right("task_detail_panel")
                .default_width(ctx.available_rect().width() * 0.5)
                .min_width(400.0)
                .show(ctx, |ui| {
                    self.draw_task_detail_panel(ui);
                });
        }

        // Demande de rafraîchissement de l'UI
        if self.is_processing.load(Ordering::Relaxed) || self.current_monitoring_index.is_some() {
            // Rafraîchit si le traitement est en cours OU si on monitore
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

/// Méthodes de dessin pour l'application
impl BatchProcessorApp {
    /// Dessine le panneau de configuration supérieur
    fn draw_config_panel(&mut self, ui: &mut egui::Ui) {
        // Active/désactive les champs si le traitement est en cours
        let processing = self.is_processing.load(Ordering::Relaxed);
        
        ui.add_enabled_ui(!processing, |ui| {
            ui.heading("Batch File Processor");
            ui.separator();

            // --- Menu de l'historique ---
            ui.horizontal(|ui| {
                ui.label("Config:");
                let mut load_config_index = None;
                
                let _menu_response = ui.menu_button("Load from History...", |ui| {
                    if self.config_history.is_empty() { ui.label("No saved configs"); }
                    for (index, config) in self.config_history.iter().enumerate() {
                        if ui.button(config.display_name()).clicked() {
                            load_config_index = Some(index);
                        }
                    }
                });

                if let Some(index) = load_config_index {
                    if let Some(config) = self.config_history.get(index) {
                        self.input_dir = config.input_dir.clone();
                        self.output_dir = config.output_dir.clone();
                        self.project_base_dir = config.project_base_dir.clone();
                        self.command_template = config.command_template.clone();
                        self.result_filename_pattern = config.result_filename_pattern.clone();
                        self.include_pattern = config.include_pattern.clone();
                        self.recursive = config.recursive;

                        let selected_config = self.config_history.remove(index);
                        self.config_history.insert(0, selected_config);
                    }
                }
            });
            ui.add_space(10.0);

            let row_spacing = 10.0; // Espace entre les lignes

            // --- Ligne Input Directory ---
            ui.horizontal(|ui| {
                ui.label("Input Directory: ");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Browse...").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                            self.input_dir = path.display().to_string();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.input_dir)
                            .desired_width(ui.available_width())
                            .hint_text("ex: /home/utilisateur/mes_fichiers"),
                    );
                });
            });
            ui.add_space(row_spacing);

            // --- Ligne Output Directory (pour les .log et les .result.csv) ---
            ui.horizontal(|ui| {
                ui.label("Output Directory:");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Browse...").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                            self.output_dir = path.display().to_string();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.output_dir)
                            .desired_width(ui.available_width())
                            .hint_text("(Dossier pour les logs et les fichiers de résultat)"),
                    );
                });
            });
            ui.add_space(row_spacing);

            // --- NOUVEAU : Ligne Project Base Directory ---
            ui.horizontal(|ui| {
                ui.label("Project Base Dir:");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Browse...").clicked() {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                            self.project_base_dir = path.display().to_string();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.project_base_dir)
                            .desired_width(ui.available_width())
                            .hint_text("(Dossier où la commande sera exécutée)"),
                    );
                });
            });
            ui.add_space(row_spacing);

            // --- Ligne Command Template ---
            ui.horizontal(|ui| {
                ui.label("Command Template:");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("❓").on_hover_text(
                        "Commande à exécuter (SANS nohup, & ou > ...)\n\
                        {input_path} - Chemin complet du fichier d'entrée\n\
                        {output_path} - (DEPRECATED, use result_filename_pattern)\n\
                        {input_file} - Nom du fichier d'entrée (ex: 'video.mp4')\n\
                        {input_stem} - Nom sans extension (ex: 'video')\n\
                        {output_dir} - Chemin complet du dossier de sortie",
                    ).clicked() {}

                    ui.add(
                        egui::TextEdit::singleline(&mut self.command_template)
                            .desired_width(ui.available_width()),
                    );
                });
            });
            ui.add_space(row_spacing);
            
            // --- NOUVEAU : Ligne Result Filename Pattern ---
            ui.horizontal(|ui| {
                ui.label("Result File Pattern:");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("❓").on_hover_text(
                        "Nom du fichier de résultat (sera placé dans 'Output Directory')\n\
                        {input_file} - Nom du fichier d'entrée (ex: 'video.mp4')\n\
                        {input_stem} - Nom sans extension (ex: 'video')",
                    ).clicked() {}

                    ui.add(
                        egui::TextEdit::singleline(&mut self.result_filename_pattern)
                            .desired_width(ui.available_width())
                            .hint_text("ex: {input_stem}.result.csv"),
                    );
                });
            });
            ui.add_space(row_spacing);

            // --- Ligne Include Pattern ---
            ui.horizontal(|ui| {
                ui.label("Include Pattern (glob):");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("❓").on_hover_text("Exemples:\n*.*, *.txt, **/*.jpg").clicked() {}
                    ui.add(
                        egui::TextEdit::singleline(&mut self.include_pattern)
                            .desired_width(ui.available_width())
                            .hint_text("ex: *.mkv"),
                    );
                });
            });
            ui.add_space(row_spacing);

            // --- Ligne Options ---
            ui.horizontal(|ui| {
                ui.label("Options:");
                ui.checkbox(&mut self.recursive, "Search Recursively");
            });

            ui.add_space(10.0);
            ui.separator();
        });
    }

    /// Dessine le panneau de statut inférieur
    fn draw_status_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            // --- Boutons Start/Stop ---
            let is_processing = self.is_processing.load(Ordering::Relaxed);
            if is_processing {
                if ui.button(egui::RichText::new("⏹ Stop").color(Color32::LIGHT_RED)).clicked() {
                    self.stop_processing();
                }
            } else {
                // output_dir sera auto-généré dans ensure_output_dir() si vide
                let inputs_invalid = self.input_dir.is_empty()
                    || self.command_template.is_empty()
                    || self.include_pattern.is_empty()
                    || self.project_base_dir.is_empty()
                    || self.result_filename_pattern.is_empty();

                ui.add_enabled_ui(!inputs_invalid, |ui| {
                    ui.horizontal(|ui| {
                        let start_button = egui::Button::new(
                            egui::RichText::new("▶ Start Processing").color(Color32::LIGHT_GREEN),
                        );
                        if ui.add(start_button).on_hover_text("Scan, generate commands, and EXECUTE them.").clicked() {
                            self.start_processing();
                        }

                        let preview_button = egui::Button::new(
                            egui::RichText::new("🔍 Display commands").color(Color32::LIGHT_BLUE),
                        );
                        if ui.add(preview_button).on_hover_text("Scan and generate commands, but DO NOT execute.").clicked() {
                            self.start_command_preview();
                        }
                    });
                });
                
                if inputs_invalid {
                    ui.label(egui::RichText::new("Please fill required fields: Input Dir, Base Dir, Command, Result Pattern, and Include Pattern.").color(Color32::YELLOW));
                }
            }

            // --- Barre de progression ---
            let total = *self.total_files.lock().unwrap();
            let processed = *self.processed_files.lock().unwrap();
            let progress = if total > 0 { processed as f32 / total as f32 } else { 0.0 };

            if total > 0 || is_processing {
                ui.add(
                    egui::ProgressBar::new(progress)
                        .text(format!("{} / {}", processed, total))
                        .desired_width(200.0),
                );
            }

            // --- Texte de statut ---
            let status_text = self.process_status.lock().unwrap().clone();
            ui.label(status_text);

            // --- Bouton Dark/Light Mode ---
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let (icon, text) = if self.dark_mode { ("☀", "Light Mode") } else { ("🌙", "Dark Mode") };
                if ui.button(format!("{} {}", icon, text)).clicked() {
                    self.dark_mode = !self.dark_mode;
                    ui.ctx().set_visuals(if self.dark_mode { egui::Visuals::dark() } else { egui::Visuals::light() });
                }
            });
        });
    }

    /// Dessine le panneau central avec la liste des tâches
    fn draw_task_list_panel(&mut self, ui: &mut egui::Ui) {
        ui.heading("Tasks");

        // --- CORRECTION : Déclarer new_selected_index ici ---
        let mut new_selected_index = self.selected_task_index;

        egui::ScrollArea::vertical().show(ui, |ui| {
            let tasks = self.task_states.lock().unwrap(); // Guard starts
            if tasks.is_empty() {
                ui.label("Click 'Start Processing' or 'Display commands' to find files...");
            }

            for (index, task) in tasks.iter().enumerate() {
                let bg_color = match task.status {
                    TaskStatus::Pending => Color32::TRANSPARENT,
                    TaskStatus::Running => Color32::from_rgb(40, 40, 0),
                    TaskStatus::Success => Color32::from_rgb(0, 40, 0),
                    TaskStatus::Failed(_) => Color32::from_rgb(60, 0, 0),
                };

                let is_selected = self.selected_task_index == Some(index);
                let bg_color = if is_selected { ui.visuals().selection.bg_fill } else { bg_color };
                
                let response = ui.add(
                    egui::Button::new(format_task_line(task))
                        .fill(bg_color)
                        .min_size(egui::vec2(ui.available_width(), 0.0))
                );

                if response.clicked() {
                    // Assigner à la variable externe
                    new_selected_index = Some(index);
                }
            }
            
            // --- CORRECTION : La logique de monitoring est DÉPLACÉE en dehors de ce closure ---

            // `tasks` (MutexGuard) is dropped here at the end of the closure
        });

        // --- CORRECTION : Logique déplacée ici ---
        // Nous sommes maintenant en dehors de la portée du MutexGuard `tasks`
        if self.selected_task_index != new_selected_index {
            self.selected_task_index = new_selected_index;
            // Cet appel &mut self est maintenant sûr
            self.start_monitoring_selected_task();
        }
    }

    /// Dessine le panneau latéral avec les détails de la tâche sélectionnée
    /// Dessine le panneau latéral avec les détails de la tâche sélectionnée
    fn draw_task_detail_panel(&mut self, ui: &mut egui::Ui) {
        // First, check if we should close the panel and handle it immediately
        let mut should_close = false;
        
        // Clone the task data we need (this releases the lock quickly)
        let task_data = {
            let tasks = self.task_states.lock().unwrap();
            self.selected_task_index.and_then(|idx| {
                tasks.get(idx).map(|task| {
                    (
                        task.file_name.clone(),
                        task.status.clone(),
                        task.result_file_path.clone(),
                        task.command.clone(),
                        task.output_log.clone(),
                    )
                })
            })
        }; // MutexGuard is dropped here
        
        if let Some((file_name, status, result_file_path, command, output_log)) = task_data {
            // --- Bouton X pour fermer ---
            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                if ui.button("✖").clicked() {
                    should_close = true;
                }
                ui.heading(format!("Details: {}", &file_name));
            });
            
            // Handle close action after the layout closure
            if should_close {
                self.selected_task_index = None;
                self.stop_monitoring();
                return;
            }
            
            ui.separator();

            // --- Panneau de gauche (Infos + Log) ---
            egui::ScrollArea::vertical().show(ui, |ui| {
                
                // --- Infos sur la tâche ---
                egui::Grid::new("task_detail_grid")
                    .num_columns(2)
                    .spacing([20.0, 4.0])
                    .striped(true)
                    .show(ui, |ui| {
                        ui.label("File:");
                        ui.label(&file_name);
                        ui.end_row();

                        ui.label("Status:");
                        ui.label(format_task_status(&status));
                        ui.end_row();

                        // --- NOUVEAU : Affiche le chemin du fichier résultat ---
                        ui.label("Result File:");
                        ui.label(result_file_path.as_ref()
                            .map(|p| p.display().to_string())
                            .unwrap_or_else(|| "N/A".to_string())
                        );
                        ui.end_row();

                        ui.label("Command:");
                        ui.add(
                            egui::TextEdit::multiline(&mut command.clone())
                                .font(egui::FontId::monospace(14.0))
                                .desired_width(f32::INFINITY),
                        );
                        ui.end_row();
                    });

                // --- Log de sortie (du lancement) ---
                ui.add_space(10.0);
                ui.separator();
                ui.heading("Launch Log (stdout/stderr)");
                ui.add(
                    egui::TextEdit::multiline(&mut output_log.clone())
                        .font(egui::FontId::monospace(14.0))
                        .desired_width(f32::INFINITY)
                        .desired_rows(5)
                );

                // --- NOUVEAU : Moniteur Live ---
                ui.add_space(10.0);
                ui.separator();
                ui.heading("Live Monitor");
                
                // Copie le contenu du moniteur
                let monitor_content = self.monitoring_output.lock().unwrap().clone();
                ui.add(
                    egui::TextEdit::multiline(&mut monitor_content.clone())
                        .font(egui::FontId::monospace(14.0))
                        .desired_width(f32::INFINITY)
                        .desired_rows(15) // Donne de la place au moniteur
                );
            });
        
        } else {
            // L'index est Some mais la tâche n'existe pas (devrait être rare)
            if self.selected_task_index.is_some() {
                self.selected_task_index = None;
                self.stop_monitoring();
            }
        }
    }
}

/// Méthodes de logique (démarrage, arrêt, monitoring)
impl BatchProcessorApp {

    /// Ajoute la configuration actuelle à l'historique et sauvegarde sur le disque
    fn add_and_save_config(&mut self) {
        let new_config = AppConfig::from_app_state(self);
        self.config_history.retain(|c| c != &new_config);
        self.config_history.insert(0, new_config);
        self.config_history.truncate(MAX_HISTORY);
        save_configs(&self.config_history);
    }

    /// Prépare l'état de l'application au démarrage d'une tâche
    fn prepare_for_task(&mut self, initial_status: &str) -> bool {
        if self.is_processing.load(Ordering::Relaxed) {
            return false;
        }

        // Arrête le monitoring
        self.stop_monitoring();
        self.selected_task_index = None;
        *self.monitoring_output.lock().unwrap() = "Select a task to see live monitor.".to_string();

        // Réinitialise l'état
        self.is_processing.store(true, Ordering::Relaxed);
        self.stop_signal.store(false, Ordering::Relaxed);
        *self.process_status.lock().unwrap() = initial_status.to_string();
        *self.total_files.lock().unwrap() = 0;
        *self.processed_files.lock().unwrap() = 0;
        self.task_states.lock().unwrap().clear();
        
        true
    }

    /// S'assure que le dossier de sortie est défini
    fn ensure_output_dir(&mut self) {
        if self.output_dir.is_empty() {
            let input_path = PathBuf::from(&self.input_dir);
            self.output_dir = input_path.join("output").to_string_lossy().to_string();
        }
    }

    /// Construit le contexte partagé à envoyer au thread d'arrière-plan
    fn get_task_context(&self) -> TaskContext {
        TaskContext {
            input_dir: self.input_dir.clone(),
            output_dir: self.output_dir.clone(),
            project_base_dir: self.project_base_dir.clone(),
            command_template: self.command_template.clone(),
            result_filename_pattern: self.result_filename_pattern.clone(),
            include_pattern: self.include_pattern.clone(),
            recursive: self.recursive,
            is_processing: self.is_processing.clone(),
            stop_signal: self.stop_signal.clone(),
            process_status: self.process_status.clone(),
            task_states: self.task_states.clone(),
            total_files: self.total_files.clone(),
            processed_files: self.processed_files.clone(),
        }
    }

    /// Appelé lorsque l'utilisateur clique sur "Start Processing"
    fn start_processing(&mut self) {
        if !self.prepare_for_task("Scanning files...") { return; }
        self.ensure_output_dir();
        self.add_and_save_config();
        
        let context = self.get_task_context();
        self.runtime.spawn(async move {
            processor::run_processing(context).await;
        });
    }

    /// Appelé lorsque l'utilisateur clique sur "Display commands"
    fn start_command_preview(&mut self) {
        if !self.prepare_for_task("Scanning files for preview...") { return; }
        self.ensure_output_dir();

        let context = self.get_task_context();
        self.runtime.spawn(async move {
            processor::run_command_preview(context).await;
        });
    }

    /// Appelé lorsque l'utilisateur clique sur "Stop"
    fn stop_processing(&mut self) {
        if self.is_processing.load(Ordering::Relaxed) {
            self.stop_signal.store(true, Ordering::Relaxed);
            *self.process_status.lock().unwrap() = "Stopping...".to_string();
        }
    }

    // --- NOUVEAU : Fonctions de Monitoring ---

    /// Arrête la boucle de monitoring en cours
    fn stop_monitoring(&mut self) {
        self.monitoring_stop_signal.store(true, Ordering::Relaxed);
        self.current_monitoring_index = None;
    }

    /// Démarre le monitoring pour la tâche actuellement sélectionnée
    fn start_monitoring_selected_task(&mut self) {
        // Arrête d'abord le moniteur précédent
        self.stop_monitoring();

        let tasks = self.task_states.lock().unwrap();
        
        // Vérifie si un index est sélectionné
        if let Some(index) = self.selected_task_index {
            // Vérifie si la tâche à cet index existe
            if let Some(task) = tasks.get(index) {
                // Vérifie si cette tâche a un fichier de résultat à monitorer
                if let Some(result_file_path) = task.result_file_path.clone() {
                    
                    // C'est bon, on lance le moniteur
                    self.current_monitoring_index = Some(index);
                    
                    // Crée un nouveau signal d'arrêt pour ce moniteur
                    let stop_signal = Arc::new(AtomicBool::new(false));
                    self.monitoring_stop_signal = stop_signal.clone();
                    
                    let monitoring_output = self.monitoring_output.clone();
                    let runtime = self.runtime.handle().clone();

                    // Initialise le panneau
                    *monitoring_output.lock().unwrap() = format!("Starting monitor for {}...", result_file_path.display());

                    // Lance la tâche de monitoring
                    runtime.spawn(async move {
                        run_monitoring_loop(stop_signal, monitoring_output, result_file_path).await;
                    });

                } else {
                    // La tâche n'a pas de fichier de résultat (ex: preview, ou échec de génération)
                    *self.monitoring_output.lock().unwrap() = "Selected task has no result file to monitor.".to_string();
                }
            } else {
                // L'index est invalide (rare)
                self.selected_task_index = None;
                *self.monitoring_output.lock().unwrap() = "Task not found.".to_string();
            }
        } else {
            // Aucune sélection
            *self.monitoring_output.lock().unwrap() = "Select a task to see live monitor.".to_string();
        }
    }
}

// --- Fonctions utilitaires ---

/// Formate une ligne de tâche pour la liste principale
fn format_task_line(task: &TaskState) -> egui::RichText {
    let icon = match task.status {
        TaskStatus::Pending => "🕒",
        TaskStatus::Running => "⚙️",
        TaskStatus::Success => "✅",
        TaskStatus::Failed(_) => "❌",
    };

    // --- NOUVEAU : texte " - n lines"
    let lines_part = match task.line_count {
        Some(n) => format!(" - {} lines", n),
        None => String::new(), // ou " - ? lines" si tu préfères
    };

    // Suffixe de statut pour affichage compact
    let status_str = match &task.status {
        TaskStatus::Pending => "Pending",
        TaskStatus::Running => "Launching...",
        TaskStatus::Success => "Launched",
        TaskStatus::Failed(_) => "Failed",
    };

    // Résultat final: "icon filename - n lines (Status)"
    let text = format!(
        "{} {}{} ({})",
        icon,
        task.file_name,
        lines_part,
        status_str
    );

    let rich_text = egui::RichText::new(text).monospace();

    match task.status {
        TaskStatus::Pending => rich_text.color(Color32::GRAY),
        TaskStatus::Running => rich_text.color(Color32::LIGHT_YELLOW),
        TaskStatus::Success => rich_text.color(Color32::LIGHT_GREEN),
        TaskStatus::Failed(_) => rich_text.color(Color32::LIGHT_RED),
    }
}

/// Formate le statut pour le panneau de détails
fn format_task_status(status: &TaskStatus) -> String {
    match status {
        TaskStatus::Pending => "Pending".to_string(),
        TaskStatus::Running => "Running (Launching...)".to_string(),
        TaskStatus::Success => "Success (Command launched in background)".to_string(),
        TaskStatus::Failed(e) => format!("Failed: {}", e),
    }
}