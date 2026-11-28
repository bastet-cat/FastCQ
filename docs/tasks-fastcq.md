# FastCQ — Features e correções

**Estado:** plano local autorizado para implementação nesta sessão. **Base:** [escopo](escopo-fastcq.md) e [refinamento técnico](refinamento-tecnico-fastcq.md). Esta lista é o catálogo local de tasks. O [plano](plano-implementacao-fastcq.md) coordena a entrega. O [catálogo de checks](checks-fastcq.md) define a validação independente. Os resultados executados estão no [relatório de implementação e validação](../reports/implementation-validation.md); itens parciais continuam abertos.

## fcq-b01

**Bug · Respeitar o limite da consulta de impacto atual.** O limite é verificado antes de expandir um item da fila. Uma expansão pode acrescentar várias arestas após o limite, mesmo com poucos arquivos distintos. A inspeção demonstra o caminho no código. O check deve reproduzir o erro antes da alteração. [Impacto atual](../src/impact_domain/mod.rs)

### Dependencies

- depends_on: []
- dependency_reason: none
- parallel_wave: 1

**B01-A — Limite observável.** A API Rust respeita o limite normalizado de nós e arestas, inclusive quando uma expansão cruza o limite e quando há arestas duplicadas. Preservar o caráter sintático e a ordem estável do resultado. [B01-C1](checks-fastcq.md#b01-c1)

## fcq-f01

**Feature · Registrar repositórios locais, worktrees e remotes.** A abertura atual recebe caminhos. O objetivo é manter uma identidade estável e uma base por repositório lógico, com visões de referências por origem. [Abertura atual](../src/repository_storage/mod.rs) · Escopo REP-01–05.

### Dependencies

- depends_on: []
- dependency_reason: none
- parallel_wave: 1

- **F01-A.** Registrar sem remote, mover o checkout com vínculo preservado e manter worktrees distintas. [F01-C1](checks-fastcq.md#f01-c1)
- **F01-B.** Associar um remote depois. Organizar a visão por provedor, proprietário e repositório. Reaproveitar estruturas e preservar referências separadas. Impedir fusão automática por nome ou OID em comum. [F01-C2](checks-fastcq.md#f01-c2)

**Fronteira e risco.** Resolver aliases e caminhos sem copiar o banco por padrão. O contrato de reconexão após mover um checkout precisa ser registrado. Sincronização com servidor paralelo é F16.

## fcq-f02

**Feature · Reconstruir e verificar o histórico Git alcançável.** A base guarda parents e alterações de arquivos contra o primeiro parent. O objetivo é recuperar a árvore suportada de qualquer revisão indexada, inclusive merges, por uma raiz ou representação verificável. [Ingestão](../src/application/historical_indexing.rs) · Escopo IDX-01–02 e IDX-04 no histórico.

### Dependencies

- depends_on: []
- dependency_reason: none
- parallel_wave: 1

- **F02-A.** Ingerir refs selecionadas de origem local ou remota, commits e parents ordenados. Reconstruir a árvore de arquivos suportados sem checkout. Registrar adições, exclusões e renames quando houver evidência. [F02-C1](checks-fastcq.md#f02-c1)
- **F02-B.** Reconciliar alterações de refs e força de atualização, distinguir histórico conhecido de alcance atual, retomar sem duplicação e reutilizar blobs compatíveis. [F02-C2](checks-fastcq.md#f02-c2)

**Fronteira e risco.** A fixture histórica usa uma fonte Git explícita, portanto pode ser construída antes do registro persistente F01. F05 integra os dois contratos. Diff estrutural verificável por parent fica em F08.

## fcq-f03

**Feature · Exportar medições reproduzíveis.** O comparativo atual reúne rodadas com engines, esquemas ou cargas diferentes. A proposta entrega um harness com resultados por operação e metadados do corpus. [Comparativo](../reports/database-comparison.md) · Escopo §13.

### Dependencies

- depends_on: []
- dependency_reason: none
- parallel_wave: 1

- **F03-A.** Registrar ingestão fria, incremental e sem alterações, bytes efetivamente processados, fases, bytes físicos com sidecars, CPU e pico de RSS. Reportar Git total e blobs indexados como referências distintas. [F03-C1](checks-fastcq.md#f03-c1)
- **F03-B.** Medir latência com amostras frias e aquecidas, p50, p95, p99 e máximo. Identificar cenário e motor. Registrar capacidade indisponível sem atribuir resultado de outro motor. [F03-C2](checks-fastcq.md#f03-c2)

**Fronteira e risco.** Cada task adiciona os cenários da capacidade que entrega. Comparação SQLite fica em F09. PostgreSQL do Maat permanece referência de snapshot, com comparação controlada apenas quando houver escopo equivalente.

## fcq-f04

**Feature · Versionar formato e perfis de fidelidade.** O codec corrente serializa estruturas inteiras e comprime com Zstandard. O objetivo é produzir resultados determinísticos com identidade explícita de formato, linguagem, gramática e perfil. [Codec atual](../src/structural_domain/mod.rs) · Escopo AST-01–02 e STO-01–02.

### Dependencies

- depends_on: []
- dependency_reason: none
- parallel_wave: 1

- **F04-A.** Formalizar a codificação canônica e a seleção de adaptador. O mesmo conteúdo normalizado deve ter o mesmo hash entre bases e processos. Alterar perfil, formato ou gramática deve separar identidades. [F04-C1](checks-fastcq.md#f04-c1)
- **F04-B.** Verificar os perfis Structural, Semantic-oriented e Lossless. Preservar elementos com efeito no comportamento, indicar cobertura e reconstruir os bytes originais no perfil Lossless. [F04-C2](checks-fastcq.md#f04-c2)

**Fronteira e risco.** Manter o formato anterior como referência. Coordenar mudanças de leitura com F06. Validar licença e compatibilidade das gramáticas fixadas.

## fcq-f05

**Feature · Publicar revisão corrente de forma atômica.** O listener da biblioteca agrupa eventos e atualiza arquivos. O objetivo é publicar um estado coerente e mantê-lo consultável enquanto outra geração é preparada. [Listener](../src/application/indexing.rs) · Escopo IDX-03–07.

### Dependencies

- depends_on: [FCQ-F01, FCQ-F02]
- dependency_reason: FCQ-F01 fornece o ID de repositório e worktree usado pelo ponteiro de publicação.
- dependency_reason: FCQ-F02 fornece a revisão base verificável e as referências Git.
- parallel_wave: 2

- **F05-A.** Publicar com guarda da base esperada. Fixar uma geração por consulta e expor progresso, falhas e cobertura. Retomar após interrupção sem misturar gerações. [F05-C1](checks-fastcq.md#f05-c1)
- **F05-B.** Reagir a criação, alteração, exclusão, rename e salvamento atômico. Conciliar perda de eventos, atualizar métricas e reaproveitar análise de arquivos intactos. Aplicar filtros configurados à worktree e registrar os caminhos efetivamente excluídos. O histórico Git continua completo. [F05-C2](checks-fastcq.md#f05-c2)

**Fronteira e risco.** A política inicial de arquivos não rastreados requer decisão. O contrato de filtros pode ser validado com configuração explícita. Recalcular resolução de relações afetadas é responsabilidade de F07.

## fcq-f06

**Feature · Verificar, recuperar e transportar a base local.** A base já tem verificação e poda. A proposta fecha compatibilidade de formato, recuperação após falha, limites e portabilidade do estado publicado. [Verificação](../src/snapshot_storage/mod.rs) · Escopo §7, §11 e §13.

### Dependencies

- depends_on: [FCQ-F04, FCQ-F05]
- dependency_reason: FCQ-F04 define formatos que a abertura deve aceitar, migrar ou rejeitar.
- dependency_reason: FCQ-F05 define a fronteira transacional e os estados a preservar após falha.
- parallel_wave: 3

- **F06-A.** Reabrir uma base transportada conforme procedimento suportado. Migrar ou solicitar reconstrução de forma explícita. Compactar sem alterar revisões retidas. [F06-C1](checks-fastcq.md#f06-c1)
- **F06-B.** Rejeitar payload inválido e excesso de recursos. Recuperar da falha de escrita sem publicar estado incompleto. Não executar código ou hooks do repositório nem expor fonte ou segredo nos diagnósticos. [F06-C2](checks-fastcq.md#f06-c2)

**Fronteira e risco.** Contabilizar arquivos auxiliares. Liberação de páginas depende do Turso. Validar contrato de abertura e recuperação antes de usar recursos de engine ainda não comprovados.

## fcq-f07

**Feature · Consultar impacto por símbolo e revisão.** A API atual percorre o índice de ocorrências por grafia. O objetivo é explicar dependentes diretos e indiretos com relações versionadas de chamada, referência, importação e dependência de módulos. [Impacto atual](../src/impact_domain/mod.rs) · Escopo IMP-01–03 e IDX-04 nas relações.

### Dependencies

- depends_on: [FCQ-F05]
- dependency_reason: FCQ-F05 fornece a revisão publicada para fixar símbolos e relações no mesmo estado.
- parallel_wave: 3

- **F07-A.** Dado símbolo, arquivo ou conjunto de alterações entre revisões, devolver afetados, distância e caminho com evidência. Distinguir resolução e inferência e indicar cobertura, ciclos e truncamento. [F07-C1](checks-fastcq.md#f07-c1)
- **F07-B.** Se um símbolo for removido, preservar a consulta dos consumidores na revisão anterior. Reavaliar chamadores intactos afetados pela mudança com reaproveitamento do AST. [F07-C2](checks-fastcq.md#f07-c2)

**Fronteira e risco.** O conjunto de alterações pode partir do diff Git e de comparação de estados. O diff estrutural completo é F08. Testes só aparecem como afetados quando houver relação rastreável.

## fcq-f08

**Feature · Produzir diff estrutural verificável por revisão e parent.** O histórico atual guarda alterações de arquivos. A proposta produz operações estruturais e prova a transformação pelo hash de destino. [Estado histórico](../src/history_storage/mod.rs) · Escopo DIF-01–02 e IDX-02.

### Dependencies

- depends_on: [FCQ-F02, FCQ-F04]
- dependency_reason: FCQ-F02 fornece o estado correto de cada parent e da revisão resultante.
- dependency_reason: FCQ-F04 fornece o formato canônico e o hash de destino.
- parallel_wave: 2

- **F08-A.** Calcular operações determinísticas de inserção, exclusão, atualização, movimento e reordenação. Aplicá-las e obter o hash esperado, inclusive contra cada parent de um merge. [F08-C1](checks-fastcq.md#f08-c1)
- **F08-B.** Comparar delta, referência e snapshot sob restrição de custo de reconstrução. Medir checkpoints e documentar sua utilidade antes de escolher uma política. [F08-C2](checks-fastcq.md#f08-c2)

## fcq-f09

**Feature · Avaliar e entregar armazenamento estrutural comprovado por benchmark.** O formato atual deduplica arquivos completos. A entrega é uma comparação reproduzível e uma decisão de adoção para packs, granularidade e estruturas sucintas, com a implementação das capacidades selecionadas. [Arquitetura](architecture/README.md) · Escopo STO-03–06, §7 e §13.

### Dependencies

- depends_on: [FCQ-F03, FCQ-F08]
- dependency_reason: FCQ-F03 fornece o método comum de medir espaço, leitura, recursos e tempo.
- dependency_reason: FCQ-F08 estabelece a carga de deltas e reconstrução para comparar formatos e checkpoints.
- parallel_wave: 3

- **F09-A.** Comparar o formato atual com packs de subárvores, dicionários, topologias sucintas e codecs. Incluir custos de índice e referência, navegação e leitura parcial. Registrar adoção ou descarte por evidência. [F09-C1](checks-fastcq.md#f09-c1)
- **F09-B.** Comparar SQLite e Turso sob o mesmo corpus, perfil e política de medição. Separar custo do motor do custo do formato. [F09-C2](checks-fastcq.md#f09-c2)

**Fronteira e risco.** O experimento pode avançar em adapter separado. Promoção de formato precisa passar pelos contratos de integridade de F04 e F06. Não assumir ganho de espaço nem troca do Turso como alvo de produto.

## fcq-f10

**Feature · Consultar fluxo dirigido com evidência.** A biblioteca passa a explicar caminhos observados entre pontos de entrada e destinos, e a fornecer dados para explicação de módulos. Escopo FLX-01–02. [Compatibilidade](refinamento-tecnico-fastcq.md#4-recorte-2--fluxo-dirigido)

### Dependencies

- depends_on: [FCQ-F07]
- dependency_reason: FCQ-F07 fornece relações dirigidas por revisão, com proveniência e classificação.
- parallel_wave: 4

- **F10-A.** Percorrer chamadas e dependências com destino opcional, limites, caminhos alternativos e controle de ciclos. Retornar evidência por passo e distinguir ausência, cobertura insuficiente e truncamento. [F10-C1](checks-fastcq.md#f10-c1)
- **F10-B.** Expor registros de módulo, entrada e fluxo que sustentem explicações por revisão. Manter a curadoria sob controle do Maat. [F10-C2](checks-fastcq.md#f10-c2)

## fcq-f11

**Feature · Buscar símbolos históricos, consultar HEAD e recuperar contexto.** A busca atual atende símbolos e referências sintáticas da worktree. A entrega amplia o contrato para revisões e orçamento do agente. [Consultas atuais](../src/application/query.rs) · Escopo QRY-01–04.

### Dependencies

- depends_on: [FCQ-F07, FCQ-F08]
- dependency_reason: FCQ-F07 fornece símbolos e relações versionados para busca, referência e explicação.
- dependency_reason: FCQ-F08 fornece evidência estrutural para mudanças e comparação histórica.
- parallel_wave: 4

- **F11-A.** Consultar símbolo, arquivo, commit, tipo, subárvore e referências por revisão e escopo. Rastrear a última mudança da função e indicar continuidade ambígua em renames. [F11-C1](checks-fastcq.md#f11-c1)
- **F11-B.** Obter snapshot de HEAD identificável e montar contexto seletivo com expansão, orçamento e proveniência. Medir materialização, tamanho, descompressão e memória. [F11-C2](checks-fastcq.md#f11-c2)

**Fronteira e risco.** Redis é uma alternativa de avaliação derivada da medição. O contrato de contexto estrutural funciona sem embeddings.

## fcq-f12

**Feature · Buscar código por significado no estado atual.** O módulo semântico tem tipos de modelo, vetor e proveniência, mas ainda não publica uma projeção persistida para consultas. [Contratos atuais](../src/semantic_domain/mod.rs) · Escopo SEM-01–04.

### Dependencies

- depends_on: [FCQ-F11]
- dependency_reason: FCQ-F11 fornece o seletor de revisão, símbolo e contexto seletivo que recebe os resultados semânticos.
- parallel_wave: 5

- **F12-A.** Publicar embeddings do HEAD ou geração da worktree. Recuperar por intenção, com elegibilidade por revisão antes do limite final e proveniência até o código. [F12-C1](checks-fastcq.md#f12-c1)
- **F12-B.** Reutilizar vetores por chunk e perfil. Validar dimensão, isolar perfis, indicar ausência de cobertura e manter a operação estrutural disponível sem provedor. Respeitar a política de envio de fonte. [F12-C2](checks-fastcq.md#f12-c2)

**Fronteira e risco.** Busca exata serve como referência. ANN exige evidência. Busca lexical é uma avaliação separada.

## fcq-f13

**Feature · Ampliar cobertura semântica com retro-varredura retomável.** Estender a projeção do estado atual às revisões históricas. Escopo SEM-03–04 e §10. [Fluxo acordado](escopo-fastcq.md#10-retro-varredura-e-prioridade)

### Dependencies

- depends_on: [FCQ-F12]
- dependency_reason: FCQ-F12 fornece identidade dos perfis, chunks, placements e cobertura para reaproveitar no histórico.
- parallel_wave: 6

- **F13-A.** Processar lotes com progresso persistido, reaproveitar vetores, retomar de forma idempotente e informar cobertura parcial quando faltar texto autorizado. [F13-C1](checks-fastcq.md#f13-c1)
- **F13-B.** Ceder prioridade para a atualização do estado atual, retomar histórico e preservar o ponteiro corrente. Reconciliar alcance após mudanças de refs. [F13-C2](checks-fastcq.md#f13-c2)

## fcq-f14

**Feature · Oferecer operações pela biblioteca Rust.** Consolidar contratos públicos para identidade, atualização, consultas, estado, métricas e ciclo de vida do listener. Não adicionar processo, CLI ou camada de transporte. · Escopo §11.

### Dependencies

- depends_on: [FCQ-F05]
- dependency_reason: FCQ-F05 fornece o contrato de ciclo de vida, status e revisão publicada que as interfaces expõem.
- parallel_wave: 3

- **F14-A.** Abrir, atualizar, cancelar, consultar estado e obter erros estáveis pela biblioteca. Expor ingestão, atualização, estatísticas, verificação e compactação conforme a capacidade disponível. [F14-C1](checks-fastcq.md#f14-c1)
- **F14-B.** Validar pela API Rust proveniência e limites. Expor impacto, fluxo, busca, histórico e contexto à medida que as respectivas tasks os liberarem. [F14-C2](checks-fastcq.md#f14-c2)

**Fronteira e risco.** Cada task de domínio entrega e valida sua operação na API Rust quando aplicável. Transporte e autenticação pertencem a aplicações consumidoras, fora do escopo da biblioteca.

## fcq-f15

**Feature · Preparar incorporação da biblioteca no Maat.** Definir fronteiras Rust–Go para as operações necessárias, preservando autoria de curadoria e origem da revisão. Escopo §8 e §11.

### Dependencies

- depends_on: [FCQ-F10, FCQ-F11, FCQ-F14]
- dependency_reason: FCQ-F10 fornece trace dirigido e dados para explicação de módulo.
- dependency_reason: FCQ-F11 fornece busca, contexto, histórico e evidência por revisão.
- dependency_reason: FCQ-F14 fornece o contrato Rust de ciclo de vida e consulta.
- parallel_wave: 5

- **F15-A.** Demonstrar as oito operações em corpus e revisão iguais, incluindo origem da evidência, identidade local, falha e estado desatualizado. [F15-C1](checks-fastcq.md#f15-c1)
- **F15-B.** Comparar opções de incorporação Rust–Go. Medir latência, empacotamento, cancelamento e recuperação. Entregar a integração após decisão da fronteira. [F15-C2](checks-fastcq.md#f15-c2)

**Fronteira e risco.** Alterações no checkout do Maat exigem autorização de implementação. Busca semântica pode ser integrada depois da paridade estrutural.

## fcq-f16

**Feature · Sincronizar objetos estruturais com um remoto paralelo.** Replicar história por objetos e referências, com restauração e retry quando Git aceitar a atualização e o remoto estrutural falhar. Os requisitos e critérios de aceite estão no escopo SYN-01–03.

### Dependencies

- depends_on: [FCQ-F06]
- dependency_reason: FCQ-F06 fornece verificação da base reconstruída, compatibilidade de formatos e recuperação sobre identidades e revisões publicadas.
- parallel_wave: 4

- **F16-A.** Transferir objetos ausentes e manifestos verificáveis. Restaurar base vazia e repetir sem retransmitir objetos existentes. Rejeitar formatos, dados e acessos inválidos. [F16-C1](checks-fastcq.md#f16-c1)
- **F16-B.** Coordenar refs Git e estruturais, com pendência explícita, retry idempotente, controle de concorrência e retenção de objetos em trânsito. Validar comandos pareados antes da integração Git definitiva. [F16-C2](checks-fastcq.md#f16-c2)

**Fronteira e risco.** O formato de transferência é independente do layout físico Turso e dos experimentos de F09. Escolha do mecanismo Git definitivo permanece aberta.

## fcq-f17

**Feature · Ampliar cobertura de linguagens por adaptadores.** Acrescentar Python, Java, C#, C, C++ e SQL à cobertura atual conforme política de fidelidade por linguagem. Escopo AST-01–02. [Gramáticas atuais](../src/parser_adapter/mod.rs)

### Dependencies

- depends_on: [FCQ-F04]
- dependency_reason: FCQ-F04 fornece o contrato de adaptador, versão de gramática e perfis.
- parallel_wave: 2

- **F17-A.** Reconhecer cada linguagem coberta e preservar elementos observáveis relevantes, incluindo indentação, preprocessamento e dialeto escolhido. Documentar erros e limites de cobertura. [F17-C1](checks-fastcq.md#f17-c1)

**Fronteira e risco.** Escolher gramáticas e dialetos com licença, compatibilidade e fixtures. Extensões CPG, CFG, DFG e resolução semântica completa permanecem posteriores conforme o escopo.
