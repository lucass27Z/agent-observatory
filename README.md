# Agent Observatory

Dashboard local para observar a atividade do GitHub Copilot CLI em tempo real. O
backend é escrito em Rust, lê eventos OpenTelemetry em JSONL e disponibiliza uma
interface HTML/CSS/JavaScript sem dependências de frontend.

![Prévia do Agent Observatory](docs/dashboard-preview.svg)

> **Escopo:** o projeto é uma ferramenta de observabilidade local para
> desenvolvimento. Ele não envia dados para um serviço externo e não substitui
> um sistema de métricas de produção.

## O que ele mostra

- eventos de spans, agentes, buscas e ferramentas recebidos por OpenTelemetry;
- tokens de entrada e saída;
- tokens lidos e gravados no cache;
- tokens de raciocínio, quando reportados;
- linhas adicionadas e removidas pelo agente;
- diff do workspace Git em relação a `HEAD`;
- atualização em tempo real por Server-Sent Events (SSE);
- indicação visual de que a telemetria foi detectada.

Os eventos mantidos em memória são limitados para evitar crescimento indefinido:
o dashboard conserva no máximo 2.000 eventos no backend e exibe os 300 mais
recentes na interface.

## Requisitos

- Rust estável com `cargo`;
- Git disponível no `PATH`;
- GitHub Copilot CLI configurado;
- um arquivo JSONL para exportação OpenTelemetry.

## Instalação e execução

Clone o repositório e entre no dashboard:

```bash
git clone https://github.com/lucass27Z/ai-agent-engineering-guide.git
cd ai-agent-engineering-guide/dashboard
```

Em um terminal, inicie o observatório apontando para o arquivo de telemetria e
para o workspace que será acompanhado:

```bash
cargo run -- \
  --otel-file /tmp/copilot-otel.jsonl \
  --workspace /caminho/do/projeto
```

Depois, abra <http://127.0.0.1:4173>.

Em outro terminal, inicie o Copilot CLI com a exportação habilitada:

```bash
cd /caminho/do/projeto
COPILOT_OTEL_FILE_EXPORTER_PATH=/tmp/copilot-otel.jsonl copilot
```

Use um arquivo JSONL novo para cada sessão quando quiser evitar que eventos
antigos sejam reprocessados.

### Opções de linha de comando

| Opção | Padrão | Descrição |
| --- | --- | --- |
| `--otel-file PATH` | nenhum | Arquivo JSONL exportado pelo OpenTelemetry. |
| `--workspace PATH` | diretório atual | Repositório Git cujo diff será exibido. |
| `--port PORT` | `4173` | Porta HTTP local. |
| `--help` | — | Exibe a ajuda e encerra. |

Exemplo usando uma porta diferente:

```bash
cargo run -- \
  --otel-file /tmp/copilot-session.jsonl \
  --workspace "$HOME/src/meu-projeto" \
  --port 8080
```

## Arquitetura

![Arquitetura do Agent Observatory](docs/architecture.svg)

O fluxo principal é:

1. o Copilot CLI grava registros OpenTelemetry no arquivo JSONL;
2. o leitor assíncrono acompanha o arquivo sem bloquear o servidor HTTP;
3. `telemetry.rs` decodifica spans e métricas suportadas;
4. `domain.rs` mantém o estado, aplica limites e agrega métricas;
5. `web.rs` expõe JSON, SSE e o diff Git;
6. a interface atualiza a linha do tempo e os cartões de métricas.

### Organização do código

| Arquivo | Responsabilidade |
| --- | --- |
| `src/main.rs` | argumentos, inicialização e bind em localhost |
| `src/domain.rs` | estado da sessão, invariantes e agregação |
| `src/telemetry.rs` | leitura e decodificação OpenTelemetry |
| `src/web.rs` | handlers HTTP, SSE e integração com Git |
| `static/index.html` | interface completa sem framework |

## Privacidade e limites

O processo escuta somente em `127.0.0.1`. Eventos e métricas ficam em memória e
não são persistidos pelo dashboard.

Prompts e resultados de ferramentas não são capturados pelo dashboard. Ainda
assim, se o exportador OpenTelemetry incluir argumentos ou conteúdo nos spans,
alguns metadados podem aparecer na linha do tempo. Não compartilhe a interface
em uma rede pública e revise a configuração do exportador antes de usar dados
sensíveis.

O diff é executado no workspace informado com:

```bash
git diff --no-ext-diff --no-color --unified=3 HEAD --
```

O conteúdo retornado é limitado a 100 KB por resposta. Arquivos não rastreados
não aparecem no diff atual; use `git status --short` para conferi-los.

## API local

| Rota | Método | Uso |
| --- | --- | --- |
| `/` | GET | Interface do dashboard. |
| `/api/events` | GET | Eventos já recebidos em JSON. |
| `/api/stats` | GET | Métricas agregadas da sessão. |
| `/api/status` | GET | Estado da telemetria e workspace. |
| `/api/diff` | GET | Diff Git do workspace. |
| `/api/stream` | GET | Stream SSE de novos eventos. |

## Desenvolvimento

Execute as verificações exigidas pelo projeto antes de abrir uma alteração:

```bash
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
cargo test --locked --all-features
```

Os testes cobrem, entre outros casos, agregação de métricas cumulativas,
proteção contra overflow em deltas, estabilidade das séries OpenTelemetry e
decodificação de um registro JSONL completo.

## Solução de problemas

### “Aguardando telemetria”

Confirme que:

1. o caminho passado em `--otel-file` é o mesmo usado por
   `COPILOT_OTEL_FILE_EXPORTER_PATH`;
2. o processo do Copilot está em execução depois do dashboard;
3. o arquivo contém uma linha JSONL terminada por nova linha;
4. o arquivo pode ser lido pelo mesmo usuário que iniciou o dashboard.

### O diff está vazio

Verifique se `--workspace` aponta para o repositório correto e rode
`git diff HEAD --` nesse diretório. O dashboard mostra apenas alterações
rastreadas em relação a `HEAD`; arquivos novos precisam ser adicionados ao Git
para aparecerem nessa visualização.

### A porta está ocupada

Inicie o dashboard com outra porta:

```bash
cargo run -- --port 4174 --otel-file /tmp/copilot-otel.jsonl
```

## Licença

Consulte a licença do repositório principal.
