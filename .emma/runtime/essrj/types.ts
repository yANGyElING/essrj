export type TaskStatus = "pending" | "doing" | "done";

export interface EmmaTask {
	id: string;
	status: TaskStatus;
}

export interface EmmaData {
	sessionId: string;
	workflowStatus: string;
	tasks: EmmaTask[];
}

export interface GitData {
	branch: string;
	staged: number;
	unstaged: number;
	untracked: number;
	ahead: number;
	behind: number;
}

export interface PiPayload {
	model: { display_name: string };
	context_window: {
		used_percentage: number | null;
		context_window_size: number;
		cache_hit_rate: number | null;
		current_usage: {
			input_tokens: number;
			cache_creation_input_tokens?: number;
			cache_read_input_tokens?: number;
		};
	};
	workspace: { project_dir: string };
	cwd: string;
	transcript_path: string;
	effort: { level: string };
	thinking: { enabled: boolean };
	session_id: string;
	session_name: string;
}

export interface FooterSnapshot {
	stdin: PiPayload;
	extra: { git: GitData };
	emma: EmmaData;
}
