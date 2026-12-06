# Agents

This document describes the various agents that make up this project and their roles.

## Overview

The project consists of several key agents that work together to provide a comprehensive AI-powered development experience:

## Main Agents

### 1. MCP (Model Communication Protocol) Agent
- **Role**: Handles communication with language models via the Model Communication Protocol
- **Responsibilities**:
  - Manages connections to various LLM backends
  - Processes tool calls and responses
  - Handles streaming responses from models
  - Manages context window limitations

### 2. Coder Agent
- **Role**: The primary coding assistant that interacts with the user and implements code changes
- **Responsibilities**:
  - Interprets user requests and translates them into code actions
  - Maintains conversation history with the user
  - Implements architectural plans and code changes
  - Manages context window usage efficiently

### 3. Repository Agent
- **Role**: Manages git repository operations and file system interactions
- **Responsibilities**:
  - Tracks and manages files in the repository
  - Handles commits, diffs, and version control operations
  - Manages ignored files and dirty states
  - Provides repository context for code understanding

### 4. Prompt Agent
- **Role**: Generates and manages prompts for language models
- **Responsibilities**:
  - Formats system parts based on different modes and options
  - Constructs appropriate prompts for various tasks
  - Manages prompt templates and their variations

## Supporting Agents

### 5. Tool Executor Agent
- **Role**: Executes external tools and commands
- **Responsibilities**:
  - Runs shell commands and scripts
  - Handles tool approvals and security checks
  - Manages tool execution context

### 6. Configuration Agent
- **Role**: Manages project configuration and settings
- **Responsibilities**:
  - Loads and merges configuration files
  - Manages model-specific settings
  - Handles credential management for different models

### 7. Context Agent
- **Role**: Maintains and manages the context window for LLM interactions
- **Responsibilities**:
  - Estimates token usage for text
  - Manages conversation history
  - Implements context summarization when needed

## Agent Interactions

The agents work together in a coordinated manner:
1. The Coder Agent receives user input and determines what actions are needed
2. It may consult the Repository Agent to understand the codebase context
3. The Prompt Agent helps construct appropriate prompts for the LLM
4. The MCP Agent handles communication with language models
5. The Tool Executor Agent runs external commands when necessary
6. The Configuration Agent provides model-specific settings and credentials

## Key Components

### Model Communication Protocol (MCP)
- Handles connection management to various LLM backends
- Manages tool specifications and calls
- Processes streaming responses from models

### Coder Implementation
- Implements the core coding functionality
- Manages conversation flow with the user
- Handles code generation and implementation tasks

### Repository Management
- Git operations and file tracking
- Contextual understanding of the codebase
- Version control integration

This architecture allows for flexible and extensible AI-assisted development capabilities.