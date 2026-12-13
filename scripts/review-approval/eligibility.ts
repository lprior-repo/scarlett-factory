export function approvesCurrentHead(
  reviewVerdict: string | undefined,
  openPullRequestNumber: number | undefined,
  reviewedPullRequestNumber: number | undefined,
  reviewedHeadSha: string | undefined,
  pullRequestHeadSha: string | undefined,
  stages: string[],
): boolean {
  return (
    reviewVerdict === 'approve' &&
    typeof openPullRequestNumber === 'number' &&
    reviewedPullRequestNumber === openPullRequestNumber &&
    typeof reviewedHeadSha === 'string' &&
    reviewedHeadSha.toLowerCase() === pullRequestHeadSha?.toLowerCase() &&
    !stages.includes('done') &&
    !stages.includes('canceled')
  );
}
