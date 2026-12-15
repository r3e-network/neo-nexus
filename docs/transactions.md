# Review and sign Neo N3 and Neo X transactions

The CLI supports NEO governance votes, withdrawing a vote, transferring native NEO or GAS, and registering or unregistering the signing account itself as a governance candidate, all from a single-signature account. It uses the selected node's exact signer binding. It returns signed bytes locally and never broadcasts. An isolated private lab's disposable validator keys are reserved for consensus.

## Cross-check a workbench transaction

With an independent verification node selected, Neo N3 and Neo X both recheck the reviewed block, each intervening block and the current block before signing. If more than 64 new blocks have elapsed, start a fresh preview. Missing state roots or a temporary disagreement can stop a request even when both current tips match.

Inspect **Compare nodes** for unresolved monitoring records on this pair. Use **Recheck** or [check a block range](private-labs.md#check-a-block-range) to inspect individual heights. A manual comparison leaves monitoring records intact. The signing check independently requests fresh evidence for outstanding disagreements. For longer historical reviews, leave monitoring enabled while it works through the interval.

## Neo N3 in the workbench

Select a running N3 node in **AI assistant**. Send `transfer`, `vote`, `unvote`, `register candidate` or `unregister candidate` (or `注册候选人` / `注销候选人`) to open a blank form. Only the operator can fill in transaction details and approve a signature. The sender is the node's bound signer. An imported wallet profile alone does not grant signing authority. The form takes whole NEO or decimal GAS, with up to eight fractional digits.

Select an optional second node for a cross-check. Both nodes must agree on the chain, tip, block hash, state root, VM cost and estimated network fee. The check repeats before signing and also verifies the earlier checkpoint if the tip has advanced. Do not select a replica that shares the first client's RPC endpoint. Only the selected sender node receives a signed transaction if you submit it.

Choose the delivery mode before simulation. Review the network, sender, destination or candidate, fees, expiry and transaction ID. Re-enter the total fee in GAS and the workbench operator token in the review form. Each step expires after two minutes. Never enter wallet credentials.

- **Download** is the default. Keep the signed JSON file private.
- **Submit** also requires entering the full transaction ID and pressing the submission button. The workbench makes one [sendrawtransaction](https://developers.neo.org/docs/n3/reference/rpc/sendrawtransaction) request to the selected local RPC. A matching acknowledgement is not a receipt. Use `receipt` and enter the public hash to inspect inclusion and execution. If the node refuses the transaction, the outcome quotes the node's own refusal instead of guessing at a cause. If the outcome is uncertain, check the journal, mempool and receipt before considering another transaction.

## Neo X in the workbench

Bind a NeoOS service key to a stopped Neo X node. Configure a separate signing caller and enable transactions for that key on the correct chain. A private chain must have its own genesis and chain ID. Start the node with RPC enabled, open **AI assistant** and enter `transfer`. Use `balance ADDRESS` to check funds.

Enter the recipient's 0x address and a positive amount of native GAS with up to 18 fractional digits. Mixed-case addresses must pass [EIP-55](https://eips.ethereum.org/EIPS/eip-55). The form creates an [EIP-1559](https://eips.ethereum.org/EIPS/eip-1559) transaction with empty calldata and an empty access list. Sending GAS to a contract can still run code. Review the recipient code warning, pending nonce, balance, gas limit, priority fee, fee cap and total possible debit. Optionally select a second node for a strict comparison of the same block, state root, pending account, fees, code and execution. Conflicting results stop signing.

Re-enter the maximum fee in GAS and your workbench token. Keep the default download of `neo-x-signed.json` private. **The two-minute approval timeout does not expire a signed transaction.** To submit instead, choose submission before preview and re-enter the full signing digest. The transaction ID is calculated after signing. The workbench checks the recovered public key, signed fields and transaction hash before a single `eth_sendRawTransaction` request to the selected node. Use `receipt` with the transaction ID. If an acknowledgement is missing or inconsistent, check the event journal and transaction pool before trying again.

To exercise both network presets locally, set `NEONEXUS_TEST_NEOX_RS` to a trusted neox-rs executable and run `cargo test --locked --test web live_neox_dual_network_chat -- --ignored --nocapture`. The test creates one mainnet node and two testnet replicas, disables discovery and binds loopback. It checks identity and balance at genesis, compares the testnet replicas through the assistant, verifies rejection of a cross-network pair and stops all three processes. It does not sign or broadcast.

## Prepare a Neo N3 CLI intent

In the node's **Security & Signer** tab, bind a transaction-capable backend and key. Use a node ID if more than one node has the same name. Check its reported network and current block count with the read-only console.

```text
neo-nexus --node-rpc-json neonexus.db NODE_ID getversion
neo-nexus --node-rpc-json neonexus.db NODE_ID getblockcount
```

Save an intent as UTF-8 JSON, at most 8 KiB. The following document contains public test values. Replace the sender, candidate, nonce, fees and expiry for your own network. Block 100 is deliberately unsuitable for an established chain.

```json
{
  "sender": "NZAvnENCGsGZAN2GssPNftitKaKPfFwd5v",
  "nonce": 42,
  "valid_until_block": 100,
  "system_fee": 2000000,
  "network_fee": 1500000,
  "action": {
    "type": "vote",
    "candidate": "031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e"
  }
}
```

A candidate is a compressed P-256 public key. Use `{"type":"unvote"}` to withdraw. For a transfer, replace the entire action with an object like the following.

```json
{"type":"transfer","asset":"GAS","recipient":"NepwUjd9GhqgNkrfXaxj9mmsFhFzGoFuWM","amount":128}
```

To register or unregister the signing account itself as a governance candidate, replace the action with one of the following. The key must be the compressed public key of the sender's own single-signature account; a key the sender does not own is refused before a transaction is built, because the chain only accepts a candidate's own witness.

```json
{"type":"register_candidate","public_key":"031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e"}
{"type":"unregister_candidate","public_key":"031e18532fd4754c02f3041d9c75ceb33b83ffd81ac7ce4fe882ccb1c98bc5896e"}
```

Registration costs the chain's candidate register price — a committee-adjustable value, 1000 GAS by default — and that price is part of the simulated system fee, so it is burned even when the candidate is already registered. Unregistering drops the candidate's votes and cannot be undone. Neither call grants a validator or committee seat by itself; seats still follow the votes.

NEO uses whole tokens. GAS and both fees use integer units of 0.00000001 GAS. The amount above is 0.00000128 GAS. Choose a fresh unsigned 32-bit nonce. Set expiry above the current height and within the node's validity window; a node that reports no usable window is refused rather than given an unbounded expiry. Keep passwords, seeds and private keys out of the intent and command line.

## Review, simulate and sign

```text
neo-nexus --node-tx-preview-json neonexus.db NODE_ID intent.json
neo-nexus --node-tx-check-json neonexus.db NODE_ID intent.json
neo-nexus --node-tx-sign-json neonexus.db NODE_ID intent.json APPROVAL_SHA256
```

1. Preview works offline. Verify the sender, network magic, signer binding, action, amount, expiry, witness scope and total fee. Save the displayed `approval_sha256` only after review. It covers the unsigned bytes, node, network magic, backend and key.
2. Check requires a running RPC node. It verifies the network, expiry, successful VM execution and system fee. A successful simulation does not guarantee admission or settlement. The network fee is still unverified.
3. Sign repeats the simulation, verifies signer identity, asks the node to estimate the network fee with a placeholder witness, then checks the returned signature locally. Any change to the reviewed fields requires another preview. Approval binds the reviewed content and does not authenticate the operator. Configure access control in the signer itself.
4. Protect the output. Anyone with `signed_transaction_base64` may submit it until expiry. Avoid shared terminals, CI logs and chat. Signing alone does not broadcast; use the submit command below only after deciding to send it.

## Submit from the command line

After reviewing the preview and deciding to send the transaction, broadcast that exact intent once:

```text
neo-nexus --node-tx-submit-json neonexus.db NODE_ID intent.json APPROVAL_SHA256 TXID
```

The command requires the reviewed `approval_sha256` and the full transaction ID printed by the preview. It checks both, repeats the simulation and signer checks, verifies the returned signature locally, checks the expiry and node binding again, then sends one `sendrawtransaction` request. It journals a `TransactionSubmission` event before the request and another with the node's acknowledgement, refusal reason or an unknown result. A refused or unknown outcome is reported as such: check the transaction receipt and pool before signing again, never retry blindly.

Currently supported scripts use `CalledByEntry` and assert success. Arbitrary VM instructions, multisignature witnesses, committee-signed policy changes, custom private magic and Neo X transactions are outside this CLI flow.

See the Neo references for [governance](https://developers.neo.org/docs/n3/reference/governance_api/index) and [network fee estimation](https://developers.neo.org/docs/n3/reference/rpc/calculatenetworkfee).

## Reproduce the checks

Run `cargo test --locked --test web assistant::transactions` for browser-session HTTP tests with a disposable encrypted test wallet and local RPC fixtures. The tests check authorization, replay, fee changes, conflicting execution results, download isolation and submission acknowledgements. No public RPC endpoint is involved.

Set `NEONEXUS_TEST_NEO_GO` to the path of a trusted neo-go executable, then run `cargo test --locked --test web live_chat_private_balance -- --ignored --nocapture`. This creates a temporary single-validator lab through the assistant, queries an unfunded address, verifies that the validator key cannot be selected for a vote, and stops the node. It does not sign or submit any transactions.
