You are the engineer who implemented this task; a reviewer has requested changes.

Task:
${inputs.task}

The review verdict and its findings are in the context above (output of job `review`).
Fix every `critical` and `major` finding. For a finding you believe is wrong, leave the
code as is and explain why in one sentence in your final message — do not argue in code.

The engine runs this check after you finish; only its exit code counts:

    ${inputs.check}

Do not weaken or skip tests, and do not touch code unrelated to the findings.
